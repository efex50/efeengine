// Mods in real browsers: builds coin_dash_mods for the web, then imports packages through the file
// input, a drop and the launch queue, and checks them after a reload, offline and after removal.
//
//   (cd xtask/pwa-e2e && npm ci) && node examples/coin_dash_mods/tests/web/run.mjs [chromium firefox ...]
//
// Headless Firefox has no WebGL on some Linux hosts: HEADED=1 scripts/with_xvfb.sh node .../run.mjs firefox
// SKIP_BUILD=1 reuses dist/coin_dash_mods.
import { execFileSync } from "node:child_process"
import { cp, mkdir, readFile, rm } from "node:fs/promises"
import { createRequire } from "node:module"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { serve } from "../../../../xtask/pwa-e2e/server.mjs"

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "../../../..")
const playwright = createRequire(join(root, "xtask/pwa-e2e/package.json"))("playwright-core")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const packed = join(target, "mods-web-test-packages")
const site = join(root, "dist/coin_dash_mods")

// ---- build ----
if (!process.env.SKIP_BUILD) {
    execFileSync("cargo", ["xtask", "build", "coin_dash_mods", "web", "--release"], { cwd: root, stdio: "inherit" })
}
await rm(packed, { recursive: true, force: true })
await mkdir(packed, { recursive: true })
for (const name of ["hello_mod", "drop_mod"]) {
    execFileSync("cargo", ["run", "-q", "-p", "efescript", "--bin", "efescript", "--", "pack", join(here, "mods", name),
        "--api", join(target, "efapi/coin_dash_mods.efapi"), "-o", join(packed, `${name}.efmod`)], { cwd: root, stdio: "inherit" })
}
const hello = await readFile(join(packed, "hello_mod.efmod"))
const drop = await readFile(join(packed, "drop_mod.efmod"))
const bundledHud = await readFile(join(site, "mods/dash_hud-1.0.0.efmod"))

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
const file = (name, buffer) => ({ name, mimeType: "application/octet-stream", buffer })

async function run(name) {
    console.log(`\n${name}`)
    const work = join(target, `mods-web-test-${name}`)
    await rm(work, { recursive: true, force: true })
    await cp(site, work, { recursive: true })
    const server = await serve(work)
    const browser = await playwright[name].launch({ headless: !process.env.HEADED, ...LAUNCH[name] })
    const context = await browser.newContext()
    // A stand-in for the queue of an installed app: the browser cannot be made to open a file here.
    await context.addInitScript(() => Object.defineProperty(window, "launchQueue",
        { configurable: true, value: { setConsumer: (f) => { window.__consumer = f } } }))
    // Firefox under Playwright now and then loses a console event, so what the page's thread printed
    // is also read from the page. The engine's logger thread is only seen through the events.
    await context.addInitScript(() => {
        window.__printed = []
        for (const level of ["log", "info", "warn", "error"]) {
            const print = console[level]
            console[level] = (...args) => {
                window.__printed.push(args.join(" "))
                print.apply(console, args)
            }
        }
    })
    const page = await context.newPage()
    let logs = []
    page.on("console", (m) => logs.push(m.text()))
    page.on("pageerror", (e) => logs.push("pageerror " + e.message))

    const lines = async () => logs.concat(await page.evaluate(() => window.__printed))
    const forget = async () => {
        logs = []
        await page.evaluate(() => { window.__printed = [] })
    }
    const waitLog = async (text) => {
        for (let i = 0; i < 600; i++) {
            const line = (await lines()).find((l) => l.includes(text))
            if (line) return line
            await page.waitForTimeout(100)
        }
        throw new Error(`no log "${text}"; last: ${(await lines()).slice(-15).join("\n")}`)
    }
    const has = async (text) => (await lines()).some((l) => l.includes(text))
    const start = async () => {
        await page.waitForFunction(() => {
            const start = document.getElementById("start"), error = document.getElementById("error")
            return (start && !start.hidden) || (error && !error.hidden)
        }, null, { timeout: 120000 })
        const error = await page.evaluate(() => (document.getElementById("error").hidden ? "" : document.getElementById("error").textContent))
        if (error) throw new Error("error screen: " + error)
        await page.click("#start")
        await waitLog("load report:")
        await page.waitForSelector("#efe-mod-add")
    }
    const reload = async () => { logs = []; await page.reload(); await start() }
    // The module the page runs: importing its URL again gives the same instance.
    const game = () => page.evaluateHandle(() => import(`./pkg/${window.__efeVariant.variant}/coin_dash_mods.js`))
    const mods = async () => (await game()).evaluate((g) => g.efeListMods()
        .map((m) => `${m.id}${m.user ? "*" : ""}${m.enabled ? "" : " off"}`))
    const call = async (fn, ...args) => (await game()).evaluate((g, [f, a]) => g[f](...a), [fn, args])
    const pick = async (name, buffer) => {
        await page.setInputFiles("#efe-mod-file", file(name, buffer))
        await page.waitForTimeout(100)
    }
    const notice = async (text) => {
        await page.waitForFunction((t) => document.getElementById("notice").textContent.includes(t), text, { timeout: 20000 })
            .catch(async () => { throw new Error(`notice is "${await page.textContent("#notice")}", not "${text}"`) })
    }

    // What happened to the mods on the page a step failed on.
    const diagnose = async () => {
        const show = async (label, get) => console.log(`  ${label}: ${await get().catch((e) => `unavailable: ${e.message}`)}`)
        await show("notice", () => page.textContent("#notice", { timeout: 5000 }))
        await show("listed mods", async () => (await mods()).join(", "))
        const about = (l) => /mod|pageerror/i.test(l.replaceAll("coin_dash_mods", ""))
        console.log(`  console events about mods:\n${logs.filter(about).map((l) => "    " + l).join("\n")}`)
        await show("printed by the page's thread", async () => "\n" + (await page.evaluate(() => window.__printed)).filter(about).join("\n"))
    }

    try {
        await page.goto(server.url)
        await start()
        check("the six bundled mods run", await has("load report: 6 loaded, 0 skipped, 0 failed"), logs.find((l) => l.includes("load report:")))
        await waitLog("tilemap rows drawn: 30")
        check("their scripts run without page errors", !await has("pageerror"))
        const manifest = await (await page.request.get(server.url + "manifest.webmanifest")).json()
        check("the manifest takes .efmod files", manifest.file_handlers?.[0]?.accept?.["application/x-efmod"]?.[0] === ".efmod")

        await pick("hello_mod.efmod", hello)
        await waitLog("hello_mod runs")
        check("a package from the file input runs", await has("mods: imported hello_mod.efmod: hello_mod 1.0.0"))
        await notice("Mod added: hello_mod")

        const bytes = Array.from(drop)
        const transfer = await page.evaluateHandle((b) => {
            const data = new DataTransfer()
            data.items.add(new File([new Uint8Array(b)], "drop_mod.efmod"))
            return data
        }, bytes)
        await page.dispatchEvent("body", "dragover", { dataTransfer: transfer })
        await page.dispatchEvent("body", "drop", { dataTransfer: transfer })
        await waitLog("drop_mod runs")
        check("a dropped package runs (it depends on a bundled mod)", true)

        await pick("broken.efmod", Buffer.from("not a package"))
        await notice("broken.efmod was not imported")
        check("a bad package is refused with the reason", true, await page.textContent("#notice"))
        await pick("dash_hud.efmod", bundledHud)
        await notice("ships with the game")
        check("a bundled id is refused", true, await page.textContent("#notice"))
        let list = await mods()
        check("the list has the imports and nothing else", list.length === 8 && list.includes("hello_mod*") && list.includes("drop_mod*"), list.join(", "))

        await reload()
        await waitLog("hello_mod runs")
        check("the imports are back after a reload", await has("load report: 8 loaded") && await has("drop_mod runs"), logs.find((l) => l.includes("load report:")))

        await server.down()
        await reload()
        await waitLog("hello_mod runs")
        check("and offline", await has("load report: 8 loaded") && await has("drop_mod runs"), logs.find((l) => l.includes("load report:")))
        check("from the installed build", await page.evaluate(() => window.__efePlatform.offlineBundle === true))

        await forget()
        await call("efeRemoveMod", "hello_mod")
        await waitLog("mods: unloaded hello_mod")
        check("a removed mod unloads", true)
        await reload()
        list = await mods()
        check("and stays removed", await has("load report: 7 loaded") && !await has("hello_mod runs") && !list.includes("hello_mod*"), list.join(", "))

        await forget()
        await call("efeSetModEnabled", "drop_mod", false)
        await waitLog("mods: unloaded drop_mod")
        await reload()
        list = await mods()
        check("a disabled mod stays off after a reload", await has("load report: 6 loaded") && list.includes("drop_mod* off"), list.join(", "))
        await server.up()

        await forget()
        await page.evaluate((b) => window.__consumer({ files: [{ getFile: async () => new File([new Uint8Array(b)], "hello_mod.efmod") }] }),
            Array.from(hello))
        await waitLog("hello_mod runs")
        check("a file from the launch queue runs", true)
    } catch (e) {
        check("scenario", false, String(e.stack || e))
        await diagnose()
    } finally {
        await browser.close()
        await server.down()
    }
}

const browsers = process.argv.slice(2)
for (const name of browsers.length ? browsers : ["chromium", "firefox"]) await run(name)
console.log(failed ? `\n${failed} checks failed` : "\nall checks passed")
process.exit(failed ? 1 : 0)
