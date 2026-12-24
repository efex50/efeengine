// The game in an <iframe> of another site. The host page is on 127.0.0.1 and the game on localhost:
// two different sites (not only two ports), so frames, storage and service workers are partitioned
// as on real portals, and both are secure contexts without certificates.
import { cp, mkdir, readFile, rm, writeFile } from "node:fs/promises"
import { createServer } from "node:http"
import { join } from "node:path"
import playwright from "playwright-core"
import { LAUNCH, check, errorText, openMenu, out, ready, soundLabel, toggleSound } from "./lib.mjs"
import { serve, shippedHeaders } from "./server.mjs"
import { builtVariants, deploy } from "./site.mjs"

const ISOLATED_PARENT = { "Cross-Origin-Opener-Policy": "same-origin", "Cross-Origin-Embedder-Policy": "require-corp" }
/** Chromium without Document-Isolation-Policy behaves as the other engines do. */
const NO_DIP = "--disable-features=DocumentIsolationPolicy"
const SANDBOX = "allow-scripts allow-same-origin allow-pointer-lock"

async function host(headers = {}) {
    let body = ""
    const server = createServer((req, res) => {
        res.writeHead(req.url === "/" ? 200 : 404, { "Content-Type": "text/html; charset=utf-8", ...headers })
        res.end(req.url === "/" ? body : "")
    })
    await new Promise((ok) => server.listen(0, "127.0.0.1", ok))
    return {
        url: `http://127.0.0.1:${server.address().port}/`,
        embed(src, attributes = "") {
            body = `<!DOCTYPE html><meta charset="utf-8"><body style="margin:0;height:3000px">
<div id="above" style="height:300px">The host page. <input id="hostinput"></div>
<iframe id="game" src="${src}" ${attributes} style="display:block;width:800px;height:450px;border:0"></iframe>
<script>window.messages = []; addEventListener("message", (e) => messages.push({ origin: e.origin, data: e.data }))</script>`
        },
        down: () => new Promise((ok) => { server.close(ok); server.closeAllConnections() }),
    }
}

/** What a browser that blocks a frame's storage does to it. */
const denyStorage = () => {
    if (window === window.top) return
    const deny = () => { throw new DOMException("blocked for this test", "SecurityError") }
    for (const name of ["indexedDB", "localStorage", "sessionStorage", "caches"]) {
        Object.defineProperty(window, name, { get: deny, configurable: true })
    }
    if (navigator.storage) navigator.storage.getDirectory = async () => deny()
}

/** Records what the page asks the browser for. */
const spy = () => {
    window.__e2e = { wakeLocks: 0, audio: [], gains: [] }
    if (navigator.wakeLock) {
        const request = navigator.wakeLock.request.bind(navigator.wakeLock)
        navigator.wakeLock.request = (type) => { window.__e2e.wakeLocks++; return request(type) }
    }
    if (window.AudioContext) {
        window.AudioContext = class extends AudioContext {
            constructor(options) { super(options); window.__e2e.audio.push(this) }
            createGain() { const gain = super.createGain(); window.__e2e.gains.push(gain); return gain }
        }
    }
}

/**
 * Firefox's driver does not see a cross-origin frame of an isolated page at all. There the frame is
 * checked from outside: the files it requested, the host API's messages and what it draws. It
 * cannot click into it either, so the game starts without the click there.
 */
const unreachable = (name, setup) => name === "firefox" && setup.parentHeaders === ISOLATED_PARENT

async function fromOutside(expected, { page, game, parent, logs, shot }) {
    const states = () => page.evaluate(() => window.messages.map((m) => m.data.state ?? m.data.type))
    const until = (wanted) => page.waitForFunction((w) => window.messages.some((m) => m.data.state === w), wanted,
        { timeout: 120000 })
    await page.goto(parent.url)
    await until("running")
    await page.waitForTimeout(4000)
    const png = await (await page.$("#game")).screenshot({ path: shot })
    const seen = await states()
    check("the game starts and draws", png.length > 3000 && !seen.includes("error"), `${png.length} bytes, ${seen}`)
    check(`and only the ${expected} package is downloaded`,
        game.log.some((p) => p.startsWith(`pkg/${expected}/`) && p.endsWith("_bg.wasm")),
        game.log.filter((p) => p.startsWith("pkg/")).join(", "))
    onlyOne(game, expected)
}

const isStub = async (dist) => {
    const paths = JSON.parse(await readFile(join(dist, "asset-manifest.json"), "utf8")).variants?.st ?? []
    const glue = paths.find((p) => /^pkg\/st\/[^/]+\.js$/.test(p))
    return !!glue && (await readFile(join(dist, glue), "utf8")).includes("STUB")
}

/**
 * One host page framing a copy of `dist`. `setup`: { dip, serverHeaders, sw, parentHeaders,
 * attributes, deny, touch, hostOrigin }.
 */
async function withFrame(title, { name, dist, headed, label }, setup, scenario) {
    console.log(`\n${name}: ${title}`)
    const work = join(out, `frame-${name}`)
    await rm(work, { recursive: true, force: true })
    await mkdir(out, { recursive: true })
    await cp(dist, work, { recursive: true })
    const parent = await host(setup.parentHeaders)
    if (setup.hostOrigin) {
        const index = join(work, "index.html")
        const html = await readFile(index, "utf8")
        const click = setup.noClick ? ` data-click-to-start="off"` : ""
        await writeFile(index, html.replace("<body>", `<body data-host-origin="${setup.hostOrigin(parent)}"${click}>`))
        await deploy(work, {})
    }
    const game = await serve(work, setup.serverHeaders === false ? {} : await shippedHeaders(work))
    parent.embed(game.url, setup.attributes)
    const launch = structuredClone(LAUNCH[name])
    if (name === "chromium" && setup.dip === false) launch.args.push(NO_DIP)
    const browser = await playwright[name].launch({ headless: !headed, ...launch })
    const logs = []
    try {
        const context = await browser.newContext({
            viewport: { width: 960, height: 600 },
            serviceWorkers: setup.sw === false ? "block" : "allow",
            hasTouch: !!setup.touch,
        })
        context.on("console", (m) => logs.push(`${m.type()}: ${m.text()}`))
        context.on("weberror", (e) => logs.push(`page error: ${e.error().message}`))
        await context.addInitScript(spy)
        if (setup.deny) await context.addInitScript(denyStorage)
        const page = await context.newPage()
        let loads = 0
        page.on("framenavigated", (f) => { if (f.url().startsWith(game.url)) loads++ })
        const open = async () => {
            await page.goto(parent.url)
            const element = await page.waitForSelector("#game")
            // Not contentFrame() alone: Firefox's driver cannot describe a cross-origin frame of an
            // isolated page.
            let frame
            for (let i = 0; i < 100 && !frame; i++) {
                frame = page.frames().find((f) => f.url().startsWith(game.url)) ?? await element.contentFrame().catch(() => null)
                if (!frame) await page.waitForTimeout(100)
            }
            await ready(frame)
            return frame
        }
        const shot = (what) => join(out, `${name}-${label}-frame-${what}.png`)
        await scenario({ browser, context, page, open, parent, game, work, logs, shot, loads: () => loads })
        await context.close()
    } catch (e) {
        check("scenario completed", false, e.message)
        console.log(logs.slice(-20).map((l) => "      " + l).join("\n"))
    } finally {
        await browser.close()
        await game.down()
        await parent.down()
    }
}

/** A click at the middle of the frame, without Playwright scrolling anything into view. */
async function clickGame(page, dy = 0) {
    const box = await (await page.$("#game")).boundingBox()
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2 + dy)
}

async function playable(page, frame, logs, shot) {
    await clickGame(page)
    await page.waitForTimeout(4000)
    const png = await (await page.$("#game")).screenshot({ path: shot })
    const error = await errorText(frame)
    // A blank frame compresses to a few hundred bytes.
    check("the game starts and draws", !error && png.length > 3000, error ? error.slice(0, 400) : `${png.length} bytes, ${shot}`)
    if (error) console.log(logs.slice(-15).map((l) => "      " + l).join("\n"))
}

const running = (frame) => frame.evaluate(() => ({
    ...window.__efeVariant,
    isolated: self.crossOriginIsolated,
}))

/** Only one wasm package was requested, service worker traffic included. */
function onlyOne(game, variant) {
    const other = variant === "mt" ? "pkg/st/" : "pkg/mt/"
    const bad = game.log.filter((p) => p.startsWith(other))
    check("the other package is never requested", bad.length === 0, bad.join(", "))
}

// [title, setup, variant expected in chromium, in firefox]
const MATRIX = [
    ["release gate: plain frame, no DIP, service workers blocked", { dip: false, sw: false }, "st", "st"],
    ["release gate on a host without any headers", { dip: false, sw: false, serverHeaders: false }, "st", "st"],
    ["plain parent, no allow, DIP", {}, "mt", "st"],
    ["plain parent, allow only, no DIP", { dip: false, attributes: `allow="cross-origin-isolated"` }, "st", "st"],
    ["isolated parent with delegation",
        { dip: false, parentHeaders: ISOLATED_PARENT, attributes: `allow="cross-origin-isolated"` }, "mt", "mt"],
    ["isolated parent without delegation, no DIP", { dip: false, parentHeaders: ISOLATED_PARENT }, "st", "mt"],
    ["sandbox, storage denied, service workers blocked",
        { dip: false, sw: false, deny: true, attributes: `sandbox="${SANDBOX}"` }, "st", "st"],
]

export async function matrix(opts) {
    const stub = await isStub(opts.dist)
    for (const [title, setup, chromium, firefox] of MATRIX) {
        const expected = opts.name === "firefox" ? firefox : chromium
        const slug = title.replace(/\W+/g, "-")
        const blind = unreachable(opts.name, setup)
        const observed = blind ? { ...setup, noClick: true, hostOrigin: (parent) => new URL(parent.url).origin } : setup
        await withFrame(`frame matrix: ${title}`, opts, observed, async (site) => {
            const { page, open, game, logs, shot, loads } = site
            if (blind) return fromOutside(expected, { ...site, shot: shot(slug) })
            const frame = await open()
            const state = await running(frame)
            check(`runs the ${expected} package`,
                state.variant === expected && state.shared === (expected === "mt") && state.isolated === (expected === "mt"),
                JSON.stringify(state))
            await playable(page, frame, logs, shot(slug))
            const workers = page.workers().length
            check(expected === "mt" ? "with worker threads" : "without any worker",
                expected === "mt" ? workers > 1 : workers === 0, `${workers} workers`)
            onlyOne(game, expected)
            check("loaded once: no reload loop", loads() === 1, `${loads()} loads`)
            const ui = await frame.evaluate(() => ({
                install: document.getElementById("pwa-install").hidden,
                update: document.getElementById("pwa-update").hidden,
                wakeLocks: window.__e2e.wakeLocks,
                fullscreen: document.getElementById("fs").hidden,
            }))
            check("no install button, no update toast, no wake lock", ui.install && ui.update && ui.wakeLocks === 0, JSON.stringify(ui))
            check("without allow=fullscreen there is no fullscreen button", ui.fullscreen)
            const audio = await frame.evaluate(() => window.__e2e.audio.map((c) => c.state))
            if (audio.length) check("audio runs after the click", audio.every((s) => s === "running"), audio.join(", "))

            // Input and a save round trip, with the real game.
            if (!game.log.some((p) => p.endsWith("ruin_blade_bg.wasm"))) return
            if (expected === "st" && stub) return console.log("  SKIP  input and saves (stub package)")
            const platform = await frame.evaluate(() => window.__efePlatform?.persistence)
            const notice = await frame.evaluate(() => {
                const n = document.getElementById("notice")
                return n.hidden ? "" : n.textContent
            })
            if (setup.deny) {
                check("saves fall back to memory and one notice says so",
                    platform === "Memory" && notice.includes("Saving is blocked"), `${platform}: ${notice}`)
                await soundLabel(frame)
                check("and the game still takes input", await toggleSound(frame, logs) === "Sound: Off")
                return
            }
            check("saves are persistent, without a warning", platform !== "Memory" && !notice.includes("Saving"), platform)
            check("input reaches the game and the setting is stored",
                await soundLabel(frame) === "Sound: On" && await toggleSound(frame, logs) === "Sound: Off")
            const again = await open()
            await clickGame(page)
            check("and it is there after a reload", await soundLabel(again) === "Sound: Off")
        })
    }
}

export async function frameBehaviour(opts) {
    await withFrame("frame: PWA prompts, updates, new tab, fullscreen", opts,
        { attributes: `allow="fullscreen; autoplay; gamepad" allowfullscreen` },
        async ({ context, page, open, game, work, logs, shot }) => {
            const frame = await open()
            check("with allow=fullscreen the button is there",
                !await frame.evaluate(() => document.getElementById("fs").hidden))
            await page.screenshot({ path: shot("start") })
            const [tab] = await Promise.all([context.waitForEvent("page"), frame.click("#newtab")])
            await ready(tab)
            const top = await tab.evaluate(() => ({ top: window === window.top, opener: !!window.opener, ...window.__efeVariant }))
            check("open in new tab gives a threaded top-level page without an opener",
                top.top && !top.opener && top.variant === "mt" && top.shared, JSON.stringify(top))
            check("and the link did not start the game in the frame",
                await frame.evaluate(() => !document.getElementById("start").hidden))
            await tab.close()

            await playable(page, frame, logs, shot("running"))
            await deploy(work, { "assets/e2e.txt": "new build" })
            await frame.evaluate(async () => (await navigator.serviceWorker.getRegistration()).update())
            await frame.waitForFunction(() => window.__efePwa.hasUpdate(), null, { timeout: 60000 })
            check("an update is downloaded without a toast over the game",
                await frame.evaluate(() => document.getElementById("pwa-update").hidden) && !await errorText(frame))
        })
}

/** "Open in new tab" from the sandbox the docs suggest. */
export async function sandboxLink(opts) {
    const flags = `${SANDBOX} allow-popups allow-popups-to-escape-sandbox`
    await withFrame("frame: new tab out of a sandbox", opts, { attributes: `sandbox="${flags}"` },
        async ({ context, open }) => {
            const frame = await open()
            const [tab] = await Promise.all([context.waitForEvent("page"), frame.click("#newtab")])
            await ready(tab)
            const top = await tab.evaluate(() => ({ isolated: self.crossOriginIsolated, ...window.__efeVariant }))
            check("the tab is a normal threaded page", top.variant === "mt" && top.isolated, JSON.stringify(top))
        })
}

/** Keyboard, wheel, touch, focus and size, with examples/input_test logging what the engine gets. */
export async function frameInput(opts) {
    const stub = await isStub(opts.dist)
    const variants = [
        ["mt", { dip: false, parentHeaders: ISOLATED_PARENT, attributes: `allow="cross-origin-isolated"` }],
        ["st", { dip: false, sw: false }],
    ]
    for (const [variant, setup] of variants) {
        if (unreachable(opts.name, setup)) {
            console.log(`\n${opts.name}: frame input, ${variant}\n  SKIP  (the driver cannot reach a threaded cross-origin frame)`)
            continue
        }
        if (variant === "st" && stub) {
            console.log(`\n${opts.name}: frame input, st\n  SKIP  (stub package)`)
            continue
        }
        await withFrame(`frame input, ${variant}`, opts, setup, async ({ page, open, logs, shot }) => {
            const frame = await open()
            const scroll = () => page.evaluate(() => window.scrollY)
            const since = (from, text) => logs.slice(from).some((l) => l.includes(text))
            const seen = async (from, text) => {
                for (let i = 0; i < 50 && !since(from, text); i++) await page.waitForTimeout(100)
                return since(from, text)
            }
            const touchAction = () => frame.evaluate(() => document.getElementById("canvas").style.touchAction)
            const wheelOverGame = async () => {
                const box = await (await page.$("#game")).boundingBox()
                await page.mouse.move(box.x + 400, box.y + 100)
                await page.mouse.wheel(0, 120)
                await page.waitForTimeout(600)
            }

            check("loading a frame neither scrolls the host page nor takes its focus",
                await scroll() === 0 && await page.evaluate(() => document.activeElement === document.body))
            await clickGame(page)
            await page.waitForTimeout(2500)
            check("the click that starts the game does not scroll the host page", await scroll() === 0, `${await scroll()}`)

            // ---- in use
            let from = logs.length
            await wheelOverGame()
            check("the wheel over the game in use goes to the game only",
                await seen(from, "[input] wheel") && await scroll() === 0, `scrollY ${await scroll()}`)
            check("and touch too", await touchAction() === "none", await touchAction())
            from = logs.length
            await page.keyboard.down("d")
            check("keys reach the game", await seen(from, "key down physical=D"))
            await page.screenshot({ path: shot(`input-${variant}`) })

            // ---- the player clicks into the host page while holding a key
            from = logs.length
            await page.mouse.click(600, 100)
            check("losing focus releases held keys", await seen(from, "key up physical=D") && await seen(from, "focus false"))
            await page.keyboard.up("d")
            check("touch scrolls the host page again", await touchAction() === "pan-x pan-y", await touchAction())
            from = logs.length
            await wheelOverGame()
            check("and so does the wheel over the game",
                await scroll() > 0 && !since(from, "[input] wheel"), `scrollY ${await scroll()}`)
            await page.evaluate(() => window.scrollTo(0, 0))

            // ---- size
            from = logs.length
            await page.evaluate(() => { document.getElementById("game").style.width = "500px" })
            check("resizing the frame resizes the game", await seen(from, "[input] size (500, 450)"),
                logs.slice(from).filter((l) => l.includes("size")).join(" | "))
            const size = await frame.evaluate(() => [canvas.width, canvas.height])
            check("with its drawing buffer", size[0] === 500 && size[1] === 450, size.join("x"))
        })
    }
    if (opts.name !== "chromium") return
    const touch = { dip: false, touch: true, parentHeaders: ISOLATED_PARENT, attributes: `allow="cross-origin-isolated"` }
    await withFrame("frame touch scrolling", opts, touch, async ({ context, page, open }) => {
        await open()
        const cdp = await context.newCDPSession(page)
        /** A finger moving up in the middle of the game; returns how far the host page scrolled. */
        const swipe = async () => {
            await page.evaluate(() => window.scrollTo(0, 0))
            await page.waitForTimeout(500)
            const point = (y) => ({ type: "touchMove", touchPoints: [{ x: 400, y }] })
            await cdp.send("Input.dispatchTouchEvent", { ...point(500), type: "touchStart" })
            for (let y = 480; y >= 300; y -= 20) {
                await cdp.send("Input.dispatchTouchEvent", point(y))
                await page.waitForTimeout(30)
            }
            await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] })
            await page.waitForTimeout(800)
            return page.evaluate(() => window.scrollY)
        }
        await clickGame(page)
        await page.waitForTimeout(2500)
        check("a swipe over the game in use stays in the game", await swipe() === 0)
        await page.evaluate(() => window.scrollTo(0, 0))
        await page.mouse.click(600, 100)
        const y = await swipe()
        check("a swipe over a game no longer in use scrolls the host page", y > 0, `scrollY ${y}`)
    })
}

export async function hostApi(opts) {
    const send = (page, message, origin) => page.evaluate(([m, o]) => {
        document.getElementById("game").contentWindow.postMessage(m, o)
    }, [message, origin])
    const messages = (page) => page.evaluate(() => window.messages.map((m) => m.data))
    const until = async (page, test) => {
        for (let i = 0; i < 50; i++) {
            const found = (await messages(page)).filter(test)
            if (found.length) return found.at(-1)
            await page.waitForTimeout(100)
        }
        return null
    }
    // Firefox threads a frame only under an isolated parent, which its driver cannot reach into.
    const setup = opts.name === "firefox" ? { sw: false }
        : { dip: false, sw: false, parentHeaders: ISOLATED_PARENT, attributes: `allow="cross-origin-isolated"` }

    await withFrame("host API: off unless configured", opts, setup, async ({ page, open, game }) => {
        await open()
        await send(page, { efe: 1, type: "hello" }, new URL(game.url).origin)
        await page.waitForTimeout(1000)
        check("nothing is sent or answered", (await messages(page)).length === 0, JSON.stringify(await messages(page)))
    })

    await withFrame("host API: another origin is configured", opts,
        { ...setup, hostOrigin: () => "https://portal.example" }, async ({ page, open, game }) => {
            const frame = await open()
            await send(page, { efe: 1, type: "hello" }, new URL(game.url).origin)
            await page.waitForTimeout(1000)
            check("this host gets nothing", (await messages(page)).length === 0, JSON.stringify(await messages(page)))
            // The game's own window is not the parent either.
            await frame.evaluate(() => postMessage({ efe: 1, type: "hello" }, "*"))
            check("and no error shows", !await errorText(frame))
        })

    await withFrame("host API: pause, resume, mute", opts,
        { ...setup, hostOrigin: (parent) => new URL(parent.url).origin }, async ({ page, open, game, logs }) => {
            const frame = await open()
            const origin = new URL(game.url).origin
            const ready = await until(page, (m) => m.type === "ready")
            check("ready arrives with a session nonce", ready?.efe === 1 && /^[0-9a-f]{32}$/.test(ready.nonce), JSON.stringify(ready))
            await send(page, { efe: 1, type: "hello" }, origin)
            check("hello is answered with the state",
                (await until(page, (m) => m.type === "state" && m.state === "ready"))?.paused === false)
            await clickGame(page)
            check("state follows the start", !!await until(page, (m) => m.state === "running"))
            const nonce = ready.nonce

            await send(page, { efe: 1, type: "pause", nonce: "0".repeat(32) }, origin)
            await send(page, { efe: 2, type: "pause", nonce }, origin)
            await page.waitForTimeout(500)
            check("a wrong nonce or version is ignored", !(await messages(page)).some((m) => m.paused))

            await send(page, { efe: 1, type: "pause", nonce }, origin)
            check("pause is acknowledged", !!await until(page, (m) => m.type === "state" && m.paused))
            // Not with the stub package, which logs nothing.
            const logsInput = logs.some((l) => l.includes("[input]"))
            if (logsInput) {
                await clickGame(page)
                await page.waitForTimeout(500)
                const from = logs.length
                await page.keyboard.press("a")
                await page.waitForTimeout(700)
                check("and the game is paused", !logs.slice(from).some((l) => l.includes("key down physical=A")))
            }
            await send(page, { efe: 1, type: "resume", nonce }, origin)
            await page.waitForTimeout(700)
            check("resume resumes", (await messages(page)).filter((m) => m.type === "state").at(-1).paused === false)
            if (logsInput) {
                const from = logs.length
                await page.keyboard.press("b")
                await page.waitForTimeout(700)
                check("and input arrives again", logs.slice(from).some((l) => l.includes("key down physical=B")))
            }

            await send(page, { efe: 1, type: "mute", nonce, muted: true }, origin)
            check("mute is acknowledged", !!await until(page, (m) => m.muted === true))
            const gains = () => frame.evaluate(() => window.__e2e.gains.map((g) => g.gain.value))
            const hasAudio = await frame.evaluate(() => window.__e2e.audio.length > 0)
            if (hasAudio) {
                check("the speakers are silenced", (await gains()).includes(0), `${await gains()}`)
                await send(page, { efe: 1, type: "mute", nonce, muted: false }, origin)
                await page.waitForTimeout(500)
                check("and unmuted again", !(await gains()).includes(0), `${await gains()}`)
            }
            check("no error", !await errorText(frame))
        })
}

/** Top-level pages: which package, offline, and two pages running different ones across an update. */
export async function standalone(opts) {
    console.log(`\n${opts.name}: standalone variants, offline, update`)
    if (!(await builtVariants(opts.dist)).includes("st")) return console.log("  SKIP  (no single-threaded package)")
    const work = join(out, `alone-${opts.name}`)
    await rm(work, { recursive: true, force: true })
    await cp(opts.dist, work, { recursive: true })
    const server = await serve(work, await shippedHeaders(work))
    const browser = await playwright[opts.name].launch({ headless: !opts.headed, ...LAUNCH[opts.name] })
    const logs = []
    try {
        const context = await browser.newContext({ viewport: { width: 960, height: 600 } })
        context.on("console", (m) => logs.push(`${m.type()}: ${m.text()}`))
        const single = server.url + "?efe_threads=off"
        const info = (tab) => tab.evaluate(async () => ({
            ...window.__efeVariant, isolated: self.crossOriginIsolated, build: window.__efeBoot.build,
            offline: window.__efePwa.offlineBundle(),
        }))
        const offlineReady = (tab) => tab.waitForFunction(() => window.__efePwa.offlineBundle(), null, { timeout: 60000 })

        const a = await context.newPage()
        await a.goto(single)
        await ready(a)
        await offlineReady(a)
        let s = await info(a)
        check("?efe_threads=off runs st on an isolated page", s.variant === "st" && s.isolated && !s.shared, JSON.stringify(s))
        check("and only st is downloaded", !server.log.some((p) => p.startsWith("pkg/mt/")))

        await server.down()
        await a.goto(server.url)
        await ready(a)
        s = await info(a)
        check("offline without a cached mt package the cached st runs", s.variant === "st" && s.offline, JSON.stringify(s))
        await server.up()

        const b = await context.newPage()
        await b.goto(server.url)
        await ready(b)
        await offlineReady(b)
        s = await info(b)
        check("an isolated standalone page runs mt", s.variant === "mt" && s.shared && s.isolated, JSON.stringify(s))

        // Both open, both packages cached; an update must bring both along.
        await a.goto(single)
        await ready(a)
        const first = (await info(a)).build
        server.log.length = 0
        const second = await deploy(work, { "assets/e2e.txt": "second" })
        await b.evaluate(async () => (await navigator.serviceWorker.getRegistration()).update())
        await b.waitForFunction(() => window.__efePwa.hasUpdate(), null, { timeout: 60000 })
        await Promise.all([b.waitForEvent("load", { timeout: 60000 }), b.click("#pwa-reload")])
        await ready(b)
        await offlineReady(b)
        const [sa, sb] = [await info(a), await info(b)]
        check("the updated page runs the new build's mt, the other keeps its build and st",
            sb.build === second && sb.variant === "mt" && sa.build === first && sa.variant === "st", JSON.stringify([sa, sb]))
        await server.down()
        await a.reload()
        await ready(a)
        await b.reload()
        await ready(b)
        const offline = [await info(a), await info(b)]
        check("offline both reload into the new build, each with its own package",
            offline.every((x) => x.build === second && x.offline) && offline[0].variant === "st" && offline[1].variant === "mt",
            JSON.stringify(offline))
        await context.close()
    } catch (e) {
        check("scenario completed", false, e.message)
        console.log(logs.slice(-20).map((l) => "      " + l).join("\n"))
    } finally {
        await browser.close()
        await server.down()
    }
}
