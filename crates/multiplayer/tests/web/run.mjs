// Browser test of the WebSocket transport: a wasm client (examples/websocket_client.rs) plays on
// a native server process (examples/websocket_server.rs) in Chromium and Firefox.
//
//   cd crates/multiplayer/tests/web && npm install && node run.mjs [chromium|firefox ...]
import { execFileSync, spawn } from "node:child_process"
import { cpSync, readFileSync, rmSync } from "node:fs"
import { createServer } from "node:http"
import { dirname, extname, join, normalize } from "node:path"
import { createInterface } from "node:readline"
import { fileURLToPath } from "node:url"
import * as playwright from "playwright-core"

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "../../../..")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const site = join(target, "multiplayer-web-test")
const cargo = (args) => execFileSync("cargo", args, { cwd: root, stdio: "inherit" })

cargo(["build", "-p", "efeengine-multiplayer", "--no-default-features", "--features", "client,websocket",
    "--example", "websocket_client", "--target", "wasm32-unknown-unknown", "-Z", "build-std=panic_abort,std"])
cargo(["build", "-p", "efeengine-multiplayer", "--features", "websocket", "--example", "websocket_server"])
rmSync(site, { recursive: true, force: true })
cpSync(join(here, "page"), site, { recursive: true })
execFileSync("wasm-bindgen", ["--target", "web", "--out-dir", join(site, "pkg"), "--out-name", "websocket_client",
    join(target, "wasm32-unknown-unknown/debug/examples/websocket_client.wasm")], { stdio: "inherit" })

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" }
async function serve() {
    const server = createServer((req, res) => {
        let path = normalize(new URL(req.url, "http://x").pathname)
        if (path.endsWith("/")) path += "index.html"
        try {
            const body = readFileSync(join(site, path))
            res.writeHead(200, { "Content-Type": TYPES[extname(path)] ?? "application/octet-stream" }).end(body)
        } catch {
            res.writeHead(404).end()
        }
    })
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve))
    return { server, origin: `http://localhost:${server.address().port}` }
}
const allowed = await serve()
const foreign = await serve()

const game = spawn(join(target, "debug/examples/websocket_server"), [allowed.origin], { stdio: ["ignore", "pipe", "inherit"] })
const url = await new Promise((resolve, reject) => {
    game.on("error", reject)
    game.on("exit", (code) => reject(new Error(`the server exited with ${code}`)))
    createInterface({ input: game.stdout }).once("line", resolve)
})

const assert = (ok, what) => { if (!ok) throw new Error(`expected ${what}`) }
/** Poll `condition` in the page until it holds. */
const until = async (page, what, condition, arg) => {
    try {
        await page.waitForFunction(condition, arg, { timeout: 20_000, polling: 20 })
    } catch {
        const state = await page.evaluate(() => [window.api.status(), [...window.api.view()]])
        throw new Error(`timed out waiting for ${what}: ${JSON.stringify(state)}`)
    }
}
async function play(page, origin) {
    await page.goto(origin + "/")
    await page.waitForFunction(() => window.play)
    await page.evaluate((url) => window.play(url), url)
}

const scenarios = {
    async "join, predicted movement, server entities"(page) {
        await play(page, allowed.origin)
        await until(page, "the avatar and both server entities", () =>
            window.api.status() === "Playing" && window.api.view().every((v) => !Number.isNaN(v)) && window.api.view()[3] === 3)
        const spinner = await page.evaluate(() => window.api.view()[2])
        await until(page, "the spinner to move", (x) => Math.abs(window.api.view()[2] - x) > 5, spinner)

        // Steps in one task: no message can arrive, so any movement is predicted.
        const [before, after] = await page.evaluate(() => {
            const x = window.api.view()[0]
            window.api.input(1)
            window.api.step(1 / 60)
            window.api.step(1 / 60)
            return [x, window.api.view()[0]]
        })
        assert(after > before, `predicted movement, got ${before} -> ${after}`)
        await until(page, "the server to move the avatar", () => window.api.view()[1] > 30)
        await page.evaluate(() => window.api.input(0))
        await until(page, "client and server to agree", () => {
            const [own, mirror] = window.api.view()
            return own > 30 && Math.abs(own - mirror) < 0.01
        })
    },
    async "a page of another origin is refused"(page) {
        await play(page, foreign.origin)
        await until(page, "the refusal", () => window.api.status().startsWith("Disconnected"))
    },
}

const wanted = process.argv.slice(2)
let failures = 0
for (const name of wanted.length ? wanted : ["chromium", "firefox"]) {
    const browser = await playwright[name].launch()
    console.log(`\n${name} ${browser.version()}`)
    for (const [title, scenario] of Object.entries(scenarios)) {
        const context = await browser.newContext()
        const page = await context.newPage()
        const log = []
        page.on("console", (m) => log.push(`${m.type()}: ${m.text()}`))
        page.on("pageerror", (e) => log.push(`pageerror: ${e.message}`))
        try {
            await scenario(page)
            console.log(`  ok    ${title}`)
        } catch (e) {
            failures++
            console.log(`  FAIL  ${title}: ${e.message}`)
            console.log(log.slice(-15).map((l) => `        ${l}`).join("\n"))
        } finally {
            await context.close()
        }
    }
    await browser.close()
}

game.kill()
allowed.server.close()
foreign.server.close()
console.log(failures ? `\n${failures} failed` : "\nall passed")
process.exit(failures ? 1 : 0)
