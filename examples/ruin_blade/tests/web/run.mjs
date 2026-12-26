// ruin_blade in Chromium (WebGL2 and WebGPU): the arcane_sparks shader mod loads, the bolts of the
// player get their sparks, and `?mods=0` and `?shader_grant=0` show none.
//
//   cd examples/ruin_blade/tests/web && npm ci && node run.mjs
//
// RUIN_NO_BUILD=1 reuses the last web build; RUIN_SHOTS=DIR is where the screenshots go;
// RUIN_BACKENDS=webgl,webgpu and RUIN_VARIANTS=mt,st narrow the run.
import { execFileSync } from "node:child_process"
import { mkdirSync, writeFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { chromium } from "playwright-core"
import { serve } from "../../../model_viewer/tests/web/server.mjs"

const root = join(dirname(fileURLToPath(import.meta.url)), "../../../..")
const shots = process.env.RUIN_SHOTS ?? join(process.env.CARGO_TARGET_DIR ?? join(root, "target"), "ruin_blade-web-test")
mkdirSync(shots, { recursive: true })
if (!process.env.RUIN_NO_BUILD) {
    execFileSync("cargo", ["xtask", "build", "ruin_blade", "web", "--release"], { cwd: root, stdio: "inherit" })
}

const BACKENDS = {
    webgl: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"],
    webgpu: ["--enable-unsafe-webgpu", "--enable-features=Vulkan", "--use-vulkan=swiftshader", "--use-angle=swiftshader", "--ignore-gpu-blocklist"],
}
const site = await serve(join(root, "dist/ruin_blade"))
const check = (ok, what) => { if (!ok) throw new Error(what) }
const sleep = (ms) => new Promise((done) => setTimeout(done, ms))

/** Pixels in the cyan of the player's sparks; the bolt's own sprite has some too. */
const cyan = (page, png) => page.evaluate(async (bytes) => {
    const image = await createImageBitmap(new Blob([new Uint8Array(bytes)], { type: "image/png" }))
    const context = new OffscreenCanvas(image.width, image.height).getContext("2d")
    context.drawImage(image, 0, 0)
    const { data } = context.getImageData(0, 0, image.width, image.height)
    let n = 0
    for (let i = 0; i < data.length; i += 4) n += data[i + 1] > 110 && data[i + 2] > 110 && data[i] < data[i + 1] * 0.75
    return n
}, [...png])

/** Starts the game with `query`, casts bolts and returns the most cyan pixels of a picture. */
async function play(browser, label, query, expected) {
    const page = await browser.newPage({ viewport: { width: 960, height: 540 } })
    const log = []
    page.on("console", (m) => log.push(`${m.type()}: ${m.text()}`))
    page.on("pageerror", (e) => log.push(`pageerror: ${e.message}`))
    try {
        await page.goto(`${site.url}?${query}`)
        for (let i = 0; !log.some((l) => l.includes(expected)); i++) {
            check(i < 600, `no "${expected}" in the log`)
            await sleep(100)
        }
        await sleep(1500)
        await page.mouse.click(480, 305) // "Play"
        await sleep(700)
        let most = 0
        for (let i = 0; i < 8; i++) {
            await page.keyboard.down("k")
            await sleep(80)
            await page.keyboard.up("k")
            await sleep(120)
            const png = await page.screenshot()
            const n = await cyan(page, png)
            if (n >= most) {
                most = n
                writeFileSync(join(shots, `${label}.png`), png)
            }
        }
        const bad = log.filter((l) => /pageerror|panicked|[Vv]alidation|pipeline failed/.test(l))
        check(bad.length === 0, `errors on the page:\n${bad.join("\n")}`)
        return most
    } catch (error) {
        await page.screenshot({ path: join(shots, `${label}-failed.png`) }).catch(() => {})
        throw new Error(`${error.message}\n${log.slice(-15).join("\n")}`)
    } finally {
        await page.close()
    }
}

let failed = 0
for (const backend of process.env.RUIN_BACKENDS?.split(",") ?? Object.keys(BACKENDS)) {
    const browser = await chromium.launch({ args: BACKENDS[backend] })
    for (const variant of process.env.RUIN_VARIANTS?.split(",") ?? ["mt", "st"]) {
        site.state.graphicsBackend = backend
        site.state.isolated = variant === "mt"
        const label = `${backend}-${variant}`
        try {
            const on = await play(browser, `${label}-on`, "", "fragment grant: true")
            const off = await play(browser, `${label}-off`, "mods=0", "mods disabled")
            const denied = await play(browser, `${label}-denied`, "shader_grant=0", "permission denied")
            console.log(`${label}: cyan pixels ${on} with the mod, ${off} without, ${denied} denied`)
            check(on > off * 1.5 + 100 && on > denied * 1.5 + 100, "the sparks do not show")
        } catch (error) {
            failed++
            console.log(`${label}: FAILED ${error.message}`)
        }
    }
    await browser.close()
}
await site.close?.()
console.log(failed ? `${failed} failed` : "all passed")
process.exit(failed ? 1 : 0)
