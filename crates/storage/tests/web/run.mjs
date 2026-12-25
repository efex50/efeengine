// Saves in real browsers: builds examples/save_game.rs with the web template, then saves a scene and
// a slot, and reads them back after a reload, offline and after an update. Also the script cache: a
// script compiled on the first visit is loaded on the second, a damaged entry is recompiled.
//
//   (cd xtask/pwa-e2e && npm ci) && node crates/storage/tests/web/run.mjs [chromium firefox ...]
//
// Headless Firefox has no WebGL on some Linux hosts: HEADED=1 scripts/with_xvfb.sh node .../run.mjs firefox
import { execFileSync } from "node:child_process"
import { cp, mkdir, readFile, readdir, rm, writeFile } from "node:fs/promises"
import { createRequire } from "node:module"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { serve } from "../../../../xtask/pwa-e2e/server.mjs"
import { deploy } from "../../../../xtask/pwa-e2e/site.mjs"

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "../../../..")
const playwright = createRequire(join(root, "xtask/pwa-e2e/package.json"))("playwright-core")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const site = join(target, "storage-web-test")

// ---- build ----
execFileSync("cargo", ["build", "--release", "-p", "efeengine-storage", "--example", "save_game",
    "--target", "wasm32-unknown-unknown", "-Z", "build-std=panic_abort,std"], { cwd: root, stdio: "inherit" })
await rm(site, { recursive: true, force: true })
await mkdir(site, { recursive: true })
execFileSync("wasm-bindgen", ["--target", "web", "--out-dir", join(site, "pkg/mt"), "--out-name", "save_game",
    join(target, "wasm32-unknown-unknown/release/examples/save_game.wasm")], { stdio: "inherit" })
const template = join(root, "templates/web")
await cp(template, site, { recursive: true, filter: (from) => !from.endsWith("README.md") })
for (const name of await readdir(template)) {
    if (!/\.(js|html|webmanifest)$/.test(name)) continue
    const text = await readFile(join(site, name), "utf8")
    await writeFile(join(site, name), text.replaceAll("{{CRATE}}", "save_game").replaceAll("{{TITLE}}", "save test"))
}
const entity = `(components: { "Transform": { "position": [0.0, 0.0], "rotation": 0.0, "scale": [1.0, 1.0] } })`
await writeFile(join(site, "asset-manifest.json"), JSON.stringify({ build_hash: "__EFE_BUILD_HASH__", files: {} }))
const first = await deploy(site, {
    "scenes/level.ron": `Scene(format: 1, name: "level", entities: [${entity}])\n`,
    "prefabs/Crate.ron": `Prefab(format: 1, name: "Crate", entities: [${entity.replace("(", "(id: Some(1), ")}])\n`,
})

// ---- scenarios ----
const LAUNCH = {
    chromium: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"] },
    firefox: { firefoxUserPrefs: { "webgl.force-enabled": true } },
}
let failed = 0
function check(name, ok, detail = "") {
    if (!ok) failed++
    console.log(`  ${ok ? "PASS" : "FAIL"}  ${name}${detail ? `  (${detail})` : ""}`)
}

/** Flips the last byte of the cached program, in whichever storage the page chose. */
function damageCachedScript() {
    const flip = (bytes) => { bytes[bytes.length - 1] ^= 1; return bytes }
    const opfs = async (dir, path) => {
        for await (const [entry, handle] of dir.entries()) {
            if (handle.kind === "directory") {
                const found = await opfs(handle, `${path}${entry}/`)
                if (found) return found
            } else if (path.includes("/cache/efa/") && entry.endsWith(".efvm")) {
                const bytes = flip(new Uint8Array(await (await handle.getFile()).arrayBuffer()))
                const out = await handle.createWritable()
                await out.write(bytes)
                await out.close()
                return "opfs"
            }
        }
    }
    const idb = async () => {
        const done = (request) => new Promise((ok, fail) => { request.onsuccess = () => ok(request.result); request.onerror = () => fail(request.error) })
        for (const { name } of await indexedDB.databases()) {
            if (!name.endsWith("/cache")) continue
            const db = await done(indexedDB.open(name))
            const keys = await done(db.transaction("files").objectStore("files").getAllKeys())
            const key = keys.find((k) => k.endsWith(".efvm"))
            if (!key) continue
            const value = await done(db.transaction("files").objectStore("files").get(key))
            await done(db.transaction("files", "readwrite").objectStore("files").put(flip(new Uint8Array(value)), key))
            db.close()
            return "idb"
        }
    }
    return (async () => (await opfs(await navigator.storage.getDirectory(), "/")) ?? (await idb()) ?? null)()
}

async function run(name) {
    console.log(`\n${name}`)
    const work = join(target, `storage-web-test-${name}`)
    await rm(work, { recursive: true, force: true })
    await cp(site, work, { recursive: true })
    const server = await serve(work)
    const browser = await playwright[name].launch({ headless: !process.env.HEADED, ...LAUNCH[name] })
    const page = await (await browser.newContext()).newPage()
    // Counts the persistence requests (and answers them: Firefox would ask the user).
    await page.addInitScript(() => {
        window.__persistCalls = 0
        if (navigator.storage?.persist) navigator.storage.persist = async () => { window.__persistCalls++; return true }
    })
    let logs = []
    page.on("console", (m) => logs.push(m.text()))
    page.on("pageerror", (e) => logs.push("pageerror " + e.message))

    const waitLog = async (text) => {
        for (let i = 0; i < 600; i++) {
            const line = logs.find((l) => l.includes(text))
            if (line) return line
            await page.waitForTimeout(100)
        }
        throw new Error(`no log "${text}"; last: ${logs.slice(-12).join("\n")}`)
    }
    /** Starts the game of the loaded page and returns its boot report. */
    const start = async () => {
        await page.waitForFunction(() => {
            const start = document.getElementById("start"), error = document.getElementById("error")
            return (start && !start.hidden) || (error && !error.hidden)
        }, null, { timeout: 120000 })
        const error = await page.evaluate(() => (document.getElementById("error").hidden ? "" : document.getElementById("error").textContent))
        if (error) throw new Error("error screen: " + error)
        await page.click("#start")
        return waitLog("E2E boot")
    }
    const reload = async () => { logs = []; await page.reload(); return start() }
    const say = (what) => page.evaluate(async (w) => (await import("./pkg/mt/save_game.js")).send_message({ Say: w }), what)
    const saved = (line) => line.includes("scene=2 ") && line.includes("slot=Some(Ok(Some(7)))")
    const script = () => logs.find((l) => l.includes("E2E script")) ?? "no script report"
    const cached = () => /ok=true .*disk_hits: 1, disk_misses: 0, disk_writes: 0, .*compiles: 0/.test(script())
    const compiled = () => /ok=true .*disk_hits: 0, disk_misses: 1, disk_writes: 1, .*compiles: 1/.test(script())
    const info = async () => { await say("info"); return waitLog("E2E info") }

    try {
        await page.goto(server.url)
        let report = await start()
        check("first start reads the bundle", report.includes("scene=1 ") && report.includes("slot=Some(Ok(None))"), report)
        check("a bundled prefab loads through the store", report.includes("prefab=1 "), report)
        check("persistent storage, ready before the game", !report.includes("Memory") && report.includes("status=Some((true, []))"))
        check("first visit compiles the script and caches it", compiled(), script())
        await page.waitForTimeout(1000)
        let details = await info()
        check("usage is known and persistence is not asked for at page load",
            details.includes("estimate: Some") && (await page.evaluate(() => window.__persistCalls)) === 0, details)

        await say("save")
        await waitLog("E2E event Saved(File(")
        await waitLog('E2E event Saved(Slot("slot"))')
        await page.waitForTimeout(500)
        logs = logs.filter((l) => !l.includes("E2E info"))
        details = await info()
        check("persistence is asked for once, after the first save",
            details.includes("eviction_protected: true") && (await page.evaluate(() => window.__persistCalls)) === 1, details)
        report = await reload()
        check("second visit loads the script from the cache", cached(), script())
        check("scene and slot are back after a reload", saved(report), report)
        check("the installed (PWA) backend is used", report.includes("backend: Pwa") && report.includes("offline_bundle: true"))
        const id = await page.evaluate(() => Object.keys(localStorage).find((k) => k.startsWith("efe-storage:")))
        check("the game's own id names the storage", id?.endsWith("/efe-save-test"), id)

        const damaged = await page.evaluate(damageCachedScript)
        report = await reload()
        check("a damaged cache entry is recompiled", compiled(), `${damaged}: ${script()}`)
        check("and the saves are untouched", saved(report), report)
        await page.waitForTimeout(1000)
        await reload()
        check("the replaced entry is used again", cached(), script())

        await server.down()
        report = await reload()
        check("scene and slot are back offline", saved(report) && report.includes("backend: Pwa"), report)
        await server.up()

        const second = await deploy(work, { "assets/v.txt": "two" })
        await page.evaluate(async () => (await navigator.serviceWorker.ready).update())
        await page.waitForFunction(() => window.__efePwa.hasUpdate(), null, { timeout: 60000 })
        logs = []
        await Promise.all([page.waitForEvent("load"), page.evaluate(() => { window.__efePwa.applyUpdate() })])
        report = await start()
        const build = await page.evaluate(() => window.__efeBoot.build)
        check("the update is running", build === second && second !== first)
        check("scene and slot are back after the update", saved(report), report)

        await say("delete")
        await waitLog("E2E event Deleted(File(")
        report = await reload()
        check("deleting the saved copy shows the bundled scene", report.includes("scene=1 "), report)
    } catch (e) {
        check("scenario", false, String(e.stack || e))
    } finally {
        await browser.close()
        await server.down()
    }
}

const browsers = process.argv.slice(2)
for (const name of browsers.length ? browsers : ["chromium", "firefox"]) await run(name)
console.log(failed ? `\n${failed} checks failed` : "\nall checks passed")
process.exit(failed ? 1 : 0)
