// Browser tests of efeengine-platform: builds examples/web_test.rs and the echo server, then runs
// every scenario in Chromium and Firefox.
//
//   cd crates/platform/tests/web && npm install && node run.mjs [chromium|firefox ...]
import { execFileSync, spawn } from "node:child_process"
import { createHash } from "node:crypto"
import { cpSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs"
import { createServer } from "node:http"
import { dirname, extname, join, normalize, relative, sep } from "node:path"
import { createInterface } from "node:readline"
import { fileURLToPath } from "node:url"
import * as playwright from "playwright-core"

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "../../../..")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const site = join(target, "platform-web-test")
const cargo = (args) => execFileSync("cargo", args, { cwd: root, stdio: "inherit" })

// ---- build ----
cargo(["build", "-p", "efeengine-platform", "--example", "web_test", "--target", "wasm32-unknown-unknown", "-Z", "build-std=panic_abort,std"])
cargo(["build", "-p", "efeengine-platform", "--features", "websocket", "--example", "ws_echo"])
rmSync(site, { recursive: true, force: true })
mkdirSync(site, { recursive: true })
execFileSync("wasm-bindgen", ["--target", "web", "--out-dir", join(site, "pkg"), "--out-name", "web_test",
    join(target, "wasm32-unknown-unknown/debug/examples/web_test.wasm")], { stdio: "inherit" })
cpSync(join(here, "page"), site, { recursive: true })

const big = Buffer.alloc(3 << 20)
for (let i = 0; i < big.length; i++) big[i] = i % 251
const bundle = {
    "start/hello.txt": "hello",
    "start/a b #1.txt": "escaped",
    "later/big.bin": big,
    "later/small.txt": "small",
    "later/tampered.txt": "not what the manifest says",
}
for (const [path, data] of Object.entries(bundle)) {
    mkdirSync(dirname(join(site, path)), { recursive: true })
    writeFileSync(join(site, path), data)
}
const sha256 = (data) => createHash("sha256").update(data).digest("hex")
const walk = (dir) => readdirSync(dir).flatMap((n) => statSync(join(dir, n)).isDirectory() ? walk(join(dir, n)) : [join(dir, n)])
const files = Object.fromEntries(walk(site)
    .map((f) => [relative(site, f).split(sep).join("/"), sha256(readFileSync(f))])
    .filter(([path]) => path !== "sw.js"))
files["later/tampered.txt"] = sha256("the original")
writeFileSync(join(site, "asset-manifest.json"), JSON.stringify({ build_hash: "test-build", files }))

// ---- servers ----
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm", ".json": "application/json" }
async function serve(isolated) {
    const server = createServer((req, res) => {
        let path = normalize(decodeURIComponent(new URL(req.url, "http://x").pathname))
        if (path.endsWith("/")) path += "index.html"
        let body
        try {
            body = readFileSync(join(site, path))
        } catch {
            res.writeHead(404).end()
            return
        }
        const headers = { "Content-Type": TYPES[extname(path)] ?? "application/octet-stream", "Cache-Control": "no-store" }
        if (isolated) Object.assign(headers, { "Cross-Origin-Opener-Policy": "same-origin", "Cross-Origin-Embedder-Policy": "require-corp" })
        res.writeHead(200, headers).end(body)
    })
    await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve))
    return { server, url: `http://localhost:${server.address().port}/` }
}
const isolated = await serve(true)
const plain = await serve(false)
const echo = spawn(join(target, "debug/examples/ws_echo"), { stdio: ["ignore", "pipe", "inherit"] })
const wsUrl = await new Promise((resolve, reject) => {
    echo.on("error", reject)
    createInterface({ input: echo.stdout }).once("line", resolve)
})

// ---- scenarios ----
const assert = (ok, what) => { if (!ok) throw new Error(`expected ${what}`) }
const OPTIONS = { gameId: "platform-test", wasmJsPath: "./pkg/web_test.js", preload: ["start/"], env: { EFE_TEST: "yes" } }

async function open(page, url = isolated.url) {
    await page.goto(url)
    await page.waitForFunction(() => window.api)
}
const boot = (page, options = {}) => page.evaluate((o) => window.api.efePlatformBoot(o, null), { ...OPTIONS, ...options })
const bootError = (page, options) => boot(page, options).then(
    () => { throw new Error(`boot succeeded with ${JSON.stringify(options)}`) },
    (e) => e.message)
const run = (page, name, ...args) => page.evaluate(([name, args]) => window.api[name](...args), [name, args])
/** Without the I/O worker storage runs in the page, where an init script can break its APIs. */
const ON_PAGE = { wasmJsPath: undefined }
const breakOpfs = () => { StorageManager.prototype.getDirectory = () => Promise.reject(new DOMException("broken", "SecurityError")) }
const breakIdb = () => { IDBFactory.prototype.open = () => { throw new DOMException("broken", "SecurityError") } }

async function persistsOverReload(page, options, persistence) {
    await open(page)
    const capabilities = await boot(page, options)
    assert(capabilities.persistence === persistence, `${persistence}, got ${capabilities.persistence}`)
    assert(capabilities.backend === "Web" && !capabilities.offlineBundle, "the plain web backend")
    await run(page, "storage_empty")
    await run(page, "storage_write", "first run")
    await open(page)
    await boot(page, options)
    await run(page, "storage_read", "first run")
}

const scenarios = {
    async "assets: preload, fetch, stream, integrity"(page) {
        await open(page)
        const progress = await page.evaluate(async (o) => {
            const seen = []
            await window.api.efePlatformBoot(o, (...p) => seen.push(p))
            return seen
        }, OPTIONS)
        assert(JSON.stringify(progress.at(-1)) === "[2,2,12]", `progress 2/2 files, 12 bytes, got ${JSON.stringify(progress)}`)
        await run(page, "assets")
    },
    async "boot errors"(page) {
        await open(page)
        assert((await bootError(page, { budgetBytes: 4 })).includes("TooLarge"), "the budget to be enforced")
        assert((await bootError(page, { preload: ["nothing.txt"] })).includes("NotFound"), "a missing file")
        assert((await bootError(page, { preload: ["later/tampered.txt"] })).includes("Integrity"), "a hash mismatch")
        assert((await bootError(page, { gameId: "a/b" })).includes("InvalidPath"), "a bad game id")
        assert((await run(page, "storage_empty").then(() => "", (e) => e.message)).includes("NotReady"), "no mounts")
    },
    async "OPFS in the I/O worker persists"(page) {
        await persistsOverReload(page, {}, "Opfs")
    },
    async "OPFS on the main thread persists"(page) {
        await persistsOverReload(page, ON_PAGE, "Opfs")
    },
    async "IndexedDB persists"(page) {
        await persistsOverReload(page, { persistence: "indexeddb" }, "IndexedDb")
    },
    async "memory does not persist"(page) {
        await open(page)
        assert((await boot(page, { persistence: "memory" })).persistence === "Memory", "Memory")
        await run(page, "storage_write", "gone")
        await open(page)
        await boot(page, { persistence: "memory" })
        await run(page, "storage_empty")
    },
    async "without OPFS: IndexedDB"(page) {
        await page.addInitScript(breakOpfs)
        await persistsOverReload(page, ON_PAGE, "IndexedDb")
    },
    async "without any storage: memory"(page) {
        await page.addInitScript(breakOpfs)
        await page.addInitScript(breakIdb)
        await open(page)
        assert((await boot(page, ON_PAGE)).persistence === "Memory", "Memory")
    },
    async "a lost save storage is not silently replaced"(page) {
        await open(page)
        assert((await boot(page, ON_PAGE)).persistence === "Opfs", "Opfs")
        await page.addInitScript(breakOpfs)
        await open(page)
        assert((await bootError(page, ON_PAGE)).includes("PermissionDenied"), "boot to fail")
        assert((await boot(page, { ...ON_PAGE, allowFallback: true })).persistence === "IndexedDb", "IndexedDb")
    },
    async "websocket"(page) {
        await open(page)
        await boot(page)
        await run(page, "websocket", wsUrl)
    },
    async "env, clocks and the thread pool"(page) {
        await open(page)
        await boot(page)
        await run(page, "host", wsUrl, true)
    },
    async "not cross-origin isolated"(page) {
        await open(page, plain.url)
        const capabilities = await boot(page)
        assert(capabilities.persistence === "Opfs", `Opfs, got ${capabilities.persistence}`)
        await run(page, "host", wsUrl, false)
        await run(page, "storage_write", "single threaded")
        await run(page, "websocket", wsUrl)
    },
    async "PWA: chosen by the handshake, keeps saves, works offline"(page, context) {
        await open(page)
        await boot(page)
        await run(page, "storage_write", "from the web")
        const register = (script) => page.evaluate(async (script) => {
            await navigator.serviceWorker.register(script)
            await navigator.serviceWorker.ready
            if (!navigator.serviceWorker.controller) {
                await new Promise((r) => navigator.serviceWorker.addEventListener("controllerchange", r, { once: true }))
            }
        }, script)
        await register("sw.js?incomplete")
        await open(page)
        assert((await boot(page)).backend === "Web", "an incomplete build to be ignored")

        await page.evaluate(async () => (await navigator.serviceWorker.getRegistration()).unregister())
        await open(page)
        await register("sw.js")
        await context.setOffline(true)
        await open(page)
        const capabilities = await boot(page)
        assert(capabilities.backend === "Pwa" && capabilities.offlineBundle, `Pwa, got ${capabilities.backend}`)
        await run(page, "storage_read", "from the web")
        // Everything, including what was not preloaded, comes from the cache.
        await run(page, "assets")
        await context.setOffline(false)
    },
}

/** Chromium can shrink the origin's quota through its debugging protocol. */
const quota = (options) => async (page, context) => {
    await open(page)
    const session = await context.newCDPSession(page)
    await session.send("Storage.overrideQuotaForOrigin", { origin: new URL(isolated.url).origin, quotaSize: 4 << 20 })
    await boot(page, options)
    await run(page, "storage_quota")
}

// ---- run ----
const wanted = process.argv.slice(2)
let failures = 0
for (const name of wanted.length ? wanted : ["chromium", "firefox"]) {
    const browser = await playwright[name].launch()
    console.log(`\n${name} ${browser.version()}`)
    const all = name !== "chromium" ? scenarios : {
        ...scenarios,
        "persistence can be requested": async (page) => {
            await open(page)
            await boot(page)
            assert(typeof await run(page, "persist") === "boolean", "an answer")
        },
        "quota errors surface (OPFS)": quota({}),
        "quota errors surface (IndexedDB)": quota({ persistence: "indexeddb" }),
    }
    for (const [title, scenario] of Object.entries(all)) {
        if (process.env.ONLY && !title.includes(process.env.ONLY)) continue
        const context = await browser.newContext()
        const page = await context.newPage()
        const log = []
        page.on("console", (m) => log.push(`${m.type()}: ${m.text()}`))
        page.on("pageerror", (e) => log.push(`pageerror: ${e.message}`))
        let timer
        try {
            await Promise.race([
                scenario(page, context),
                new Promise((_, reject) => { timer = setTimeout(() => reject(new Error("timed out")), 90_000) }),
            ])
            console.log(`  ok    ${title}`)
        } catch (e) {
            failures++
            console.log(`  FAIL  ${title}: ${e.message}`)
            console.log(log.slice(-15).map((l) => `        ${l}`).join("\n"))
        } finally {
            clearTimeout(timer)
            await context.close()
        }
    }
    await browser.close()
}

echo.kill()
isolated.server.close()
plain.server.close()
console.log(failures ? `\n${failures} failed` : "\nall passed")
process.exit(failures ? 1 : 0)
