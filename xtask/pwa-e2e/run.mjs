// End to end PWA checks of one example's web build (docs/PWA_PLAN.md P5.3).
//
//   node run.mjs [example] [--build] [--dist DIR] [--browser chromium,firefox] [--headed]
//
// Serves a copy of dist/<example>/ without COOP/COEP headers. Screenshots go to out/.
import { execFileSync } from "node:child_process"
import { cp, mkdir, rm, readFile } from "node:fs/promises"
import { existsSync } from "node:fs"
import { dirname, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { parseArgs } from "node:util"
import playwright from "playwright-core"
import { serve } from "./server.mjs"
import { deploy, readManifest } from "./site.mjs"

const here = dirname(fileURLToPath(import.meta.url))
const root = resolve(here, "../..")
const { values: opts, positionals } = parseArgs({
    allowPositionals: true,
    options: {
        build: { type: "boolean" }, dist: { type: "string" }, headed: { type: "boolean" },
        browser: { type: "string", default: "chromium,firefox" },
    },
})
const example = positionals[0] || "coin_dash"
const dist = resolve(opts.dist || join(root, "dist", example))
if (opts.build) execFileSync("cargo", ["xtask", "build", example, "web", "--release"], { cwd: root, stdio: "inherit" })
if (!existsSync(join(dist, "asset-manifest.json"))) throw new Error(`${dist} is not a web build (use --build)`)

const LAUNCH = {
    chromium: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"] },
    firefox: { firefoxUserPrefs: { "webgl.force-enabled": true } },
}

// Content the boot preload has to pick up, added to the copy so that every example has some.
const EXTRA = {
    "scenes/e2e level.ron": "Scene(format: 1, name: \"e2e\")\n",
    "prefabs/E2e.ron": "Prefab(format: 1)\n",
    "scripts/e2e.efvm": "efvm",
    "mods/e2e.efmod": "efmod",
    "assets/e2e.txt": "build one",
}

let failed = 0
function check(name, ok, detail = "") {
    if (!ok) failed++
    console.log(`  ${ok ? "PASS" : "FAIL"}  ${name}${detail ? `  (${detail})` : ""}`)
}

/** Loads until the start panel (ready) or the error panel shows. */
async function ready(page) {
    await page.waitForFunction(() => {
        const start = document.getElementById("start"), error = document.getElementById("error")
        return (start && !start.hidden) || (error && !error.hidden)
    }, null, { timeout: 120000 })
    const error = await page.evaluate(() => (document.getElementById("error").hidden ? "" : document.getElementById("error").textContent))
    if (error) throw new Error("error screen: " + error)
}

const state = (page) => page.evaluate(async () => ({
    isolated: self.crossOriginIsolated,
    controlled: !!navigator.serviceWorker.controller,
    build: window.__efeBoot?.build ?? null,
    bootOffline: window.__efeBoot?.offlineBundle,
    offline: window.__efePwa.offlineBundle(),
    update: window.__efePwa.hasUpdate(),
    caches: (await caches.keys()).filter((n) => n.startsWith("efe-app")),
}))

const fetchText = (page, path) => page.evaluate(async (p) => (await fetch(p)).text(), path)

/** Frames differ from a blank canvas: counts distinct colors of the screenshot. */
async function colors(page, png) {
    return page.evaluate(async (b64) => {
        const img = new Image()
        img.src = "data:image/png;base64," + b64
        await img.decode()
        const c = document.createElement("canvas")
        c.width = img.width
        c.height = img.height
        const g = c.getContext("2d")
        g.drawImage(img, 0, 0)
        const data = g.getImageData(0, 0, c.width, c.height).data
        const seen = new Set()
        for (let i = 0; i < data.length; i += 4 * 97) seen.add(data[i] << 16 | data[i + 1] << 8 | data[i + 2])
        return seen.size
    }, png.toString("base64"))
}

async function startGame(page, shot, logs) {
    await page.click("#start")
    await page.waitForTimeout(4000)
    const png = await page.screenshot({ path: shot })
    const error = await page.evaluate(() => (document.getElementById("error").hidden ? "" : document.getElementById("error").textContent))
    const n = await colors(page, png)
    check("game starts and draws", !error && n > 2, error ? error.slice(0, 400) : `${n} colors, ${shot}`)
    if (error || n <= 2) console.log(logs.slice(-15).map((l) => "      " + l).join("\n"))
}

async function installability(page, name, manifest) {
    const link = await page.evaluate(() => document.querySelector("link[rel=manifest]")?.href)
    const m = await page.evaluate(async (u) => (await fetch(u)).json(), link)
    const icons = await page.evaluate(async (list) => Promise.all(list.map(async (i) => {
        const bitmap = await createImageBitmap(await (await fetch(i.src)).blob())
        return `${bitmap.width}x${bitmap.height}` === i.sizes
    })), m.icons)
    check("manifest is complete and its icons have the declared sizes",
        !!(m.name && m.short_name && m.start_url && m.display) && icons.every(Boolean)
        && ["192x192", "512x512"].every((s) => m.icons.some((i) => i.sizes === s)) && m.icons.some((i) => i.purpose === "maskable"),
        `name "${m.name}", display ${m.display}`)
    if (name === "chromium") {
        const cdp = await page.context().newCDPSession(page)
        const { errors } = await cdp.send("Page.getAppManifest")
        const { installabilityErrors } = await cdp.send("Page.getInstallabilityErrors")
        check("Chromium parses the manifest without errors", errors.length === 0, JSON.stringify(errors))
        // Playwright contexts are incognito-like; that alone is reported as an installability error.
        const real = installabilityErrors.filter((e) => e.errorId !== "in-incognito")
        check("Chromium reports no installability errors", real.length === 0, JSON.stringify(installabilityErrors))
        await cdp.detach()
    }
    check("every file of the build is precached", await page.evaluate(async (paths) => {
        for (const path of paths) {
            const url = new URL(path.split("/").map(encodeURIComponent).join("/"), location.href)
            if (!await caches.match(url.href)) return false
        }
        return true
    }, Object.keys(manifest.files)), `${Object.keys(manifest.files).length} files`)
}

async function run(name) {
    console.log(`\n${name}: ${example}`)
    const work = join(here, "out", `site-${name}`)
    await rm(work, { recursive: true, force: true })
    await mkdir(dirname(work), { recursive: true })
    await cp(dist, work, { recursive: true })
    const first = await deploy(work, EXTRA)
    const server = await serve(work)
    const browser = await playwright[name].launch({ headless: !opts.headed, ...LAUNCH[name] })
    const logs = []
    try {
        const context = await browser.newContext({ viewport: { width: 960, height: 600 } })
        context.on("console", (m) => logs.push(`${m.type()}: ${m.text()}`))
        context.on("weberror", (e) => logs.push(`page error: ${e.error().message}`))
        const tabA = await context.newPage()

        // ---- first visit
        await tabA.goto(server.url)
        await ready(tabA)
        let s = await state(tabA)
        check("service worker controls the page and it is cross-origin isolated", s.controlled && s.isolated, JSON.stringify(s))
        check("complete offline bundle reported", s.offline && s.bootOffline && s.build === first)
        await installability(tabA, name, await readManifest(work))
        const boot = await tabA.evaluate(() => {
            const files = window.__efeBoot.take()
            const text = (p) => new TextDecoder().decode(files.get(p))
            return { paths: [...files.keys()].sort(), scene: text("scenes/e2e level.ron"), again: window.__efeBoot.take() }
        })
        const wanted = Object.keys((await readManifest(work)).files).filter((p) => /^(scenes|prefabs)\/|^scripts\/.*\.efvm$|^mods\/.*\.efmod$/.test(p)).sort()
        check("boot preload holds scenes, prefabs, .efvm and .efmod, once",
            JSON.stringify(boot.paths) === JSON.stringify(wanted) && boot.scene === EXTRA["scenes/e2e level.ron"] && boot.again === null,
            boot.paths.join(", "))
        await startGame(tabA, join(here, "out", `${name}-${example}.png`), logs)

        // ---- offline
        await server.down()
        await tabA.reload()
        await ready(tabA)
        s = await state(tabA)
        check("offline reload boots the engine, isolated", s.isolated && s.offline && s.build === first, JSON.stringify(s))
        await startGame(tabA, join(here, "out", `${name}-${example}-offline.png`), logs)
        await server.up()

        // ---- update with two tabs
        await tabA.reload()
        await ready(tabA)
        const tabB = await context.newPage()
        await tabB.goto(server.url)
        await ready(tabB)
        await tabB.evaluate(() => { window.__marker = 1 })
        server.log.length = 0
        const second = await deploy(work, { "assets/e2e.txt": "build two" })
        await tabA.evaluate(async () => (await navigator.serviceWorker.getRegistration()).update())
        await tabA.waitForFunction(() => window.__efePwa.hasUpdate(), null, { timeout: 60000 })
        const downloaded = [...new Set(server.log)].sort()
        check("the update downloads only what changed",
            JSON.stringify(downloaded) === JSON.stringify(["asset-manifest.json", "assets/e2e.txt", "sw.js"]), downloaded.join(", "))
        const active = JSON.parse(await fetchText(tabA, "asset-manifest.json"))
        check("while the update waits, pages get the active build's manifest and files",
            active.build_hash === first && await fetchText(tabA, "assets/e2e.txt") === "build one")

        await tabA.evaluate(() => { window.__marker = 1 })
        await Promise.all([tabA.waitForEvent("load", { timeout: 60000 }), tabA.click("#pwa-reload")])
        await ready(tabA)
        s = await state(tabA)
        check("applying the update reloads that tab into the new build",
            s.build === second && s.offline && s.isolated && await fetchText(tabA, "assets/e2e.txt") === "build two", JSON.stringify(s))
        await tabB.waitForFunction(() => window.__efePwa.hasUpdate(), null, { timeout: 30000 })
        const b = await state(tabB)
        check("the other tab keeps running the old build and offers the reload",
            await tabB.evaluate(() => window.__marker === 1) && b.build === first && b.caches.length === 2
            && await fetchText(tabB, "assets/e2e.txt") === "build one"
            && JSON.parse(await fetchText(tabB, "asset-manifest.json")).build_hash === first, JSON.stringify(b))
        await startGame(tabB, join(here, "out", `${name}-${example}-old-tab.png`), logs)

        await tabB.reload()
        await ready(tabB)
        await tabB.waitForFunction(async () => (await caches.keys()).filter((n) => n.startsWith("efe-app")).length === 1, null, { timeout: 30000 })
            .catch(() => {})
        s = await state(tabB)
        check("after it reloads it has the new build and the old cache is gone",
            s.build === second && s.caches.length === 1 && s.caches[0].endsWith(second), JSON.stringify(s.caches))

        await server.down()
        await tabB.reload()
        await ready(tabB)
        s = await state(tabB)
        check("the new build boots offline", s.build === second && s.isolated && await fetchText(tabB, "assets/e2e.txt") === "build two")
        await server.up()
        await context.close()

        // ---- no isolation possible: an actionable message
        const bare = await browser.newContext({ serviceWorkers: "block" })
        const page = await bare.newPage()
        await page.goto(server.url)
        await page.waitForSelector("#error:not([hidden])", { timeout: 30000 })
        const text = await page.textContent("#error")
        check("without isolation the page says what to fix",
            text.includes("not cross-origin isolated") && text.includes("Cross-Origin-Embedder-Policy"))
        await bare.close()
    } catch (e) {
        check("run completed", false, e.message)
        console.log(logs.slice(-20).map((l) => "      " + l).join("\n"))
    } finally {
        await browser.close()
        await server.down()
    }
}

for (const name of opts.browser.split(",")) await run(name)
console.log(failed ? `\n${failed} check(s) failed` : "\nall checks passed")
process.exit(failed ? 1 : 0)
