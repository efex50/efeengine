// Browser clients against a native server: Chromium and Firefox join the same room at the same
// time, see each other, walk with prediction and see the boxes of the server. The handshake
// compares the level geometry, so this also proves that native and wasm32 compute the same one.
//
//   cargo build -p physics_net --no-default-features --features server --bin physics_net_server
//   cargo xtask build physics_net web --release
//   (cd xtask/pwa-e2e && npm ci) && node examples/physics_net/tests/web/run.mjs [chromium firefox ...]
//   (Firefox needs a display for WebGL: scripts/with_xvfb.sh node ...)
import { spawn } from "node:child_process"
import { mkdirSync } from "node:fs"
import { createRequire } from "node:module"
import { createServer } from "node:net"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { serve } from "../../../../xtask/pwa-e2e/server.mjs"

const root = join(dirname(fileURLToPath(import.meta.url)), "../../../..")
const playwright = createRequire(join(root, "xtask/pwa-e2e/package.json"))("playwright-core")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const shots = join(target, "physics_net-web-test")
mkdirSync(shots, { recursive: true })
const LAUNCH = {
    chromium: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"] },
    firefox: { headless: !process.env.DISPLAY, firefoxUserPrefs: { "webgl.force-enabled": true } },
}

const freePort = () => new Promise((ok) => {
    const s = createServer().listen(0, "127.0.0.1", () => { const { port } = s.address(); s.close(() => ok(port)) })
})
const port = await freePort()
const server = spawn(join(target, "debug/physics_net_server"),
    ["--transport", "ws", "--listen", `127.0.0.1:${port}`, "--seconds", "120"], { stdio: "inherit" })
process.on("exit", () => server.kill())
const site = await serve(join(root, "dist/physics_net"))

/** The newest `physics_net view` line of a page, parsed. */
function parse(line) {
    const field = (name) => line.match(new RegExp(`${name}=(\\S*)`))?.[1] ?? ""
    const rows = (text) => text.split(";").filter(Boolean).map((r) => r.split(":"))
    return {
        status: line.match(/status=(.*?) jumps=/)?.[1] ?? "",
        jumps: Number(field("jumps")),
        players: new Map(rows(field("players")).map((r) => [r[0], r[2].split(",").map(Number)])),
        boxes: rows(field("boxes")),
    }
}

async function until(what, page, condition, ms = 40_000) {
    const end = Date.now() + ms
    while (Date.now() < end) {
        if (page.view && condition(page.view)) return
        await new Promise((ok) => setTimeout(ok, 100))
    }
    throw new Error(`${page.name}: expected ${what}; last view: ${JSON.stringify(page.view?.line)}\n${page.log.slice(-15).join("\n")}`)
}

async function open(name) {
    const browser = await playwright[name].launch(LAUNCH[name])
    const tab = await browser.newPage({ viewport: { width: 640, height: 480 } })
    const page = { name, browser, tab, view: null, log: [] }
    tab.on("pageerror", (e) => page.log.push(`pageerror: ${e}`))
    tab.on("console", (m) => {
        const text = m.text()
        if (text.includes("physics_net view")) page.view = { ...parse(text), line: text }
        else page.log.push(`${m.type()}: ${text}`)
    })
    await tab.goto(`${site.url}?server=ws://127.0.0.1:${port}&name=${name}`)
    await tab.getByText("Click to start").click()
    return page
}

const names = process.argv.slice(2).length ? process.argv.slice(2) : ["chromium", "firefox"]
const pages = []
let code = 0
try {
    pages.push(...await Promise.all(names.map(open)))
    await Promise.all(pages.map(async (page) => {
        await until(`${names.length} players and 3 boxes`, page, (v) => v.players.size === names.length && v.boxes.length === 3)
        console.log(`  ok    ${page.name}: joined, sees ${names.length} player(s) and 3 boxes`)
    }))
    // One after the other, so that it is clear who moved.
    for (const page of pages) {
        const before = new Map(page.view.players)
        await page.tab.locator("canvas").first().click()
        await page.tab.keyboard.down("KeyW")
        const far = (v) => [...v.players].some(([slot, p]) => before.has(slot) && Math.hypot(p[0] - before.get(slot)[0], p[2] - before.get(slot)[2]) > 1)
        await until("to walk more than 1 m", page, far)
        await page.tab.keyboard.up("KeyW")
        await Promise.all(pages.filter((p) => p !== page).map((p) => until(`to see ${page.name} walk`, p, far)))
        console.log(`  ok    ${page.name}: walked, the others saw it`)
        await page.tab.screenshot({ path: join(shots, `${page.name}.png`) })
    }
    for (const page of pages) {
        const errors = page.log.filter((l) => l.startsWith("pageerror"))
        if (errors.length) throw new Error(`${page.name}: ${errors.join("; ")}`)
    }
} catch (e) {
    console.error(`  FAIL  ${e.message}`)
    code = 1
}
await Promise.all(pages.map((p) => p.browser.close()))
await site.down()
process.exit(code)
