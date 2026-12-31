// The browser client against a native server and a native bot, in Chromium and Firefox; also in an
// <iframe> of another site.
//
//   cd examples/net_game/tests/web && npm install && node run.mjs [chromium|firefox ...]
//   (Firefox without a display: scripts/with_xvfb.sh node run.mjs firefox)
//
// NET_GAME_NO_BUILD=1 reuses the last builds; NET_GAME_SHOTS=DIR is where the screenshots go.
import { execFileSync, spawn } from "node:child_process"
import { randomBytes } from "node:crypto"
import { mkdirSync, readFileSync } from "node:fs"
import { createServer } from "node:http"
import { createServer as createTcpServer } from "node:net"
import { dirname, extname, join, normalize } from "node:path"
import { createInterface } from "node:readline"
import { fileURLToPath } from "node:url"
import * as playwright from "playwright-core"

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "../../../..")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const dist = join(root, "dist/net_game")
const shots = process.env.NET_GAME_SHOTS ?? join(target, "net_game-web-test")
const cargo = (args) => execFileSync("cargo", args, { cwd: root, stdio: "inherit" })

if (!process.env.NET_GAME_NO_BUILD) {
    cargo(["xtask", "build", "net_game", "web", "--release"])
    cargo(["build", "-p", "net_game"])
}
mkdirSync(shots, { recursive: true })

const COINS = 14
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm", ".json": "application/json",
    ".webmanifest": "application/manifest+json", ".png": "image/png", ".ico": "image/x-icon" }
const site = createServer((req, res) => {
    let path = normalize(decodeURIComponent(new URL(req.url, "http://x").pathname))
    if (path.endsWith("/")) path += "index.html"
    try {
        const body = readFileSync(join(dist, path))
        res.writeHead(200, { "Content-Type": TYPES[extname(path)] ?? "application/octet-stream",
            "Cross-Origin-Opener-Policy": "same-origin", "Cross-Origin-Embedder-Policy": "require-corp" }).end(body)
    } catch {
        res.writeHead(404).end()
    }
})
await new Promise((resolve) => site.listen(0, "127.0.0.1", resolve))
const origin = `http://localhost:${site.address().port}`
// A page of another site that frames the game: 127.0.0.1 and localhost are two sites.
let framed = ""
const host = createServer((req, res) => {
    res.writeHead(req.url === "/" ? 200 : 404, { "Content-Type": "text/html; charset=utf-8" })
    res.end(req.url === "/" ? `<!DOCTYPE html><meta charset="utf-8"><body style="margin:0">
<iframe id="game" src="${framed}" style="display:block;width:960px;height:680px;border:0"></iframe>` : "")
})
await new Promise((resolve) => host.listen(0, "127.0.0.1", resolve))

const children = new Set()
process.on("exit", () => children.forEach((c) => c.kill()))
/** A native process and the lines it has printed. */
function start(name, args, env = {}) {
    const child = spawn(join(target, "debug", name), args, {
        stdio: ["ignore", "pipe", "inherit"],
        env: { ...process.env, ...env },
    })
    children.add(child)
    const lines = []
    createInterface({ input: child.stdout }).on("line", (l) => lines.push(l))
    const exit = new Promise((resolve) => child.on("close", (code) => { children.delete(child); resolve(code) }))
    return { child, lines, exit }
}

const assert = (ok, what) => { if (!ok) throw new Error(`expected ${what}`) }
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))
async function until(what, condition, ms = 30_000) {
    const deadline = Date.now() + ms
    for (;;) {
        const value = condition()
        if (value) return value
        assert(Date.now() < deadline, what)
        await sleep(20)
    }
}

/** A `net_game view` console line of the browser client. */
function parseView(line) {
    const field = (key) => line.match(new RegExp(` ${key}=(\\S*)`))?.[1] ?? ""
    const list = (text) => text ? text.split(",").map((item) => item.split(":")) : []
    const players = Object.fromEntries(list(field("players")).map(([name, score, x, y, own]) =>
        [name, { score: +score, x: +x, y: +y, own: own === "1" }]))
    return { status: field("status"), corrections: +field("corrections"), players,
        coins: list(field("coins")).map(([x, y]) => ({ x: +x, y: +y })) }
}

/** A page, its console and the newest view the game logged there. */
async function watch(context) {
    const page = await context.newPage()
    const log = []
    page.on("console", (m) => log.push(m.text()))
    page.on("pageerror", (e) => log.push(`pageerror: ${e.message}`))
    const view = () => {
        const line = log.findLast((l) => l.includes("net_game view "))
        return line && parseView(line)
    }
    return { page, log, view }
}

async function open(context, query) {
    const browser = await watch(context)
    await browser.page.goto(`${origin}/${query}`)
    await browser.page.click("#play", { timeout: 60_000 })
    return browser
}

const OFFLINE = "This game needs a connection, and its server cannot be reached."

/** The leaderboard as the page has it: each row's cells, and whether it is the own one. */
const board = (page) => page.getByRole("list", { name: "Leaderboard" }).getByRole("listitem").evaluateAll((rows) =>
    rows.map((row) => ({ cells: [...row.children].map((c) => c.textContent), own: row.getAttribute("aria-current") === "true" })))

/** What is under the middle of an element: the canvas, if the element lets the pointer through. */
const under = (locator) => locator.evaluate((element) => {
    const r = element.getBoundingClientRect()
    return document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)?.id
})

/** Hold exactly these keys. */
async function hold(page, held, wanted) {
    for (const key of held) if (!wanted.includes(key)) { await page.keyboard.up(key); held.delete(key) }
    for (const key of wanted) if (!held.has(key)) { await page.keyboard.down(key); held.add(key) }
}

async function play(context, name) {
    const server = start("net_game_server", ["--transport", "ws,tcp", "--listen", "127.0.0.1:0", "--coins", `${COINS}`,
        "--seconds", "150"])
    const [ws, tcp] = await until("the server to listen", () =>
        server.lines.length >= 2 && server.lines.slice(0, 2).map((l) => l.split(" ")[1]))

    const browser = await open(context, `?server=ws://${ws}&name=web`)
    const own = () => browser.view()?.players.web
    await until("the browser player to join", () => browser.view()?.status === "Playing" && own()?.own, 60_000)

    // key presses move the player: right, then up
    const held = new Set()
    const from = { ...own() }
    await hold(browser.page, held, ["d"])
    await until("D to move the player right", () => own().x > from.x + 40)
    await hold(browser.page, held, ["w"])
    await until("W to move the player up", () => own().y > from.y + 30)
    await hold(browser.page, held, [])

    // the leaderboard is in the DOM, and does not take the pointer away from the game
    const alone = await board(browser.page)
    // (coins lie at random places, so the walk above may have taken one)
    assert(alone.length === 1 && alone[0].own && alone[0].cells.join() === `1.,web,${own().score}`,
        `the own row: ${JSON.stringify(alone)}`)
    assert(await under(browser.page.getByRole("list", { name: "Leaderboard" })) === "canvas", "clicks to pass the board")

    const bot = start("net_game_client", ["--headless", "--transport", "tcp", "--connect", tcp, "--name", "bot", "--bot",
        "--until-coins", `${COINS}`, "--seconds", "90"])
    let done = false
    bot.exit.then(() => { done = true })
    let shot = false
    let final
    const deadline = Date.now() + 90_000
    while (!done) {
        assert(Date.now() < deadline, "the coins to be collected")
        const view = browser.view()
        const { web, bot: other } = view.players
        if (web && other) {
            const total = web.score + other.score
            if (total === COINS) final = view
            if (!shot && total >= 4 && view.coins.length >= 3) {
                await browser.page.screenshot({ path: join(shots, `net_game_web${name === "chromium" ? "" : "_" + name}.png`) })
                shot = true
            }
        }
        // the browser player goes for the nearest coin, with the keyboard
        const distance = (c) => Math.hypot(c.x - web.x, c.y - web.y)
        const coin = web && view.coins.toSorted((a, b) => distance(a) - distance(b))[0]
        const keys = []
        if (coin) {
            if (coin.x - web.x > 6) keys.push("d")
            if (web.x - coin.x > 6) keys.push("a")
            if (coin.y - web.y > 6) keys.push("w")
            if (web.y - coin.y > 6) keys.push("s")
        }
        await hold(browser.page, held, keys)
        await sleep(100)
    }
    await hold(browser.page, held, [])
    assert(await bot.exit === 0, `the bot to succeed: ${bot.lines}`)
    assert(shot, "a screenshot with both players")

    // both saw both players, and agree with each other and with the server on the scores
    const atBot = Object.fromEntries(bot.lines.filter((l) => l.startsWith("player ")).map((l) =>
        [l.match(/name=(\S+)/)[1], +l.match(/score=(\d+)/)[1]]))
    const counted = { bot: 0, web: 0 }
    for (const line of server.lines.filter((l) => l.startsWith("coin "))) {
        counted[line.match(/name=(\S+)/)[1]] = +line.match(/score=(\d+)/)[1]
    }
    assert(final, "the browser to see all coins collected")
    const atBrowser = { bot: final.players.bot.score, web: final.players.web.score }
    console.log(`  scores: server ${JSON.stringify(counted)}, browser ${JSON.stringify(atBrowser)}, `
        + `bot ${JSON.stringify({ bot: atBot.bot, web: atBot.web })}; browser corrections ${final.corrections}`)
    assert(counted.bot === atBot.bot && counted.web === atBot.web, "the bot to agree with the server")
    assert(counted.bot === atBrowser.bot && counted.web === atBrowser.web, "the browser to agree with the server")
    assert(counted.bot + counted.web === COINS, `${COINS} coins`)

    server.child.kill()
    await until("the browser to notice that the server is gone", () => browser.view().status.startsWith("Disconnected"))
}

/** A port nothing listens on, for a server that starts later. */
async function freePort() {
    const probe = createTcpServer()
    await new Promise((resolve) => probe.listen(0, "127.0.0.1", resolve))
    const { port } = probe.address()
    await new Promise((resolve) => probe.close(resolve))
    return port
}

async function offline(context, name) {
    const port = await freePort()
    const browser = await watch(context)
    // count the connections the page opens and see when each has ended
    await browser.page.addInitScript(() => {
        window.tries = []
        window.WebSocket = class extends WebSocket {
            constructor(...args) {
                super(...args)
                window.tries.push(this)
            }
        }
    })
    await browser.page.goto(`${origin}/?server=ws://127.0.0.1:${port}&name=late`)
    await browser.page.click("#play", { timeout: 60_000 })
    const message = browser.page.getByRole("status")
    await message.getByText(OFFLINE).waitFor({ timeout: 60_000 })
    const retry = browser.page.getByRole("button", { name: "Retry now" })
    await retry.waitFor()
    await browser.page.screenshot({ path: join(shots, `net_game_web_offline_${name}.png`) })

    // Enter, a click beside the button and the button each try at once, long before the next
    // try by itself (5 s after a failure)
    const failed = () => browser.page.waitForFunction(() => window.tries.at(-1).readyState === WebSocket.CLOSED, null,
        { timeout: 30_000 })
    const triesAtOnce = async (what, act) => {
        await failed()
        await sleep(300)
        const count = await browser.page.evaluate(() => window.tries.length)
        await act()
        await browser.page.waitForFunction((n) => window.tries.length > n, count, { timeout: 2_000 })
            .catch(() => assert(false, `${what} to try again at once`))
    }
    await triesAtOnce("Enter", () => browser.page.keyboard.press("Enter"))
    await triesAtOnce("a click on the message", async () => {
        const box = await message.boundingBox()
        await browser.page.mouse.click(box.x + box.width / 2, box.y + box.height / 2)
    })
    await triesAtOnce("the button", () => retry.click())

    await failed()
    const server = start("net_game_server", ["--transport", "ws", "--listen", `127.0.0.1:${port}`, "--seconds", "60"])
    await until("the server to listen", () => server.lines.length >= 1)
    await retry.click()
    await until("the button to reconnect", () => browser.view()?.status === "Playing", 3_000)
    await retry.waitFor({ state: "detached" })
    await until("the own row", () => browser.view()?.players.late?.own)
    const rows = await board(browser.page)
    assert(rows.length === 1 && rows[0].own && rows[0].cells[1] === "late", `the own row: ${JSON.stringify(rows)}`)
    assert(await message.getByText(OFFLINE).count() === 0, "the message to be gone")
}

async function inFrame(context, name) {
    const server = start("net_game_server", ["--transport", "ws,tcp", "--listen", "127.0.0.1:0", "--seconds", "150"])
    const [ws, tcp] = await until("the server to listen", () =>
        server.lines.length >= 2 && server.lines.slice(0, 2).map((l) => l.split(" ")[1]))
    framed = `${origin}/?server=ws://${ws}&name=framed`
    const browser = await watch(context)
    await browser.page.goto(`http://127.0.0.1:${host.address().port}/`)
    const game = browser.page.frameLocator("#game")
    await game.locator("#play").click({ timeout: 60_000 })
    const own = () => browser.view()?.players.framed
    await until("the framed player to join", () => browser.view()?.status === "Playing" && own()?.own, 60_000)

    // a second client that stands still and reports how far it saw each player walk
    const watcher = start("net_game_client", ["--headless", "--transport", "tcp", "--connect", tcp, "--name", "watcher",
        "--seconds", "12"])
    await until("the second client to see the framed player", () => browser.view()?.players.watcher)
    await game.locator("canvas").click()
    const held = new Set()
    const from = { ...own() }
    await hold(browser.page, held, ["d"])
    await until("D to move the player right", () => own().x > from.x + 40)
    await hold(browser.page, held, ["w"])
    await until("W to move the player up", () => own().y > from.y + 30)
    await hold(browser.page, held, [])
    await browser.page.screenshot({ path: join(shots, `net_game_web_framed_${name}.png`) })

    assert(await watcher.exit === 0, `the second client to succeed: ${watcher.lines}`)
    const line = watcher.lines.find((l) => l.startsWith("player ") && l.includes("name=framed "))
    const walked = +(line?.match(/walked=(\d+)/)?.[1] ?? 0)
    console.log(`  the second client saw the framed player walk ${walked}`)
    assert(walked > 60, `the second client to see the movement: ${watcher.lines}`)
}

async function playWithTickets(context, name) {
    const keyHex = randomBytes(32).toString("hex")
    const server = start(
        "net_game_server",
        [
            "--public",
            "--renet-listen", "127.0.0.1:0",
            "--ws-listen", "127.0.0.1:0",
            "--issuer-listen", "127.0.0.1:0",
            "--key-env", "NET_GAME_WEB_KEY",
            "--origin", origin,
            "--allow-missing-origin",
            "--room-id", "1",
            "--coins", `${COINS}`,
            "--seconds", "150",
        ],
        { NET_GAME_WEB_KEY: keyHex },
    )
    const [renetLine, wsLine, issuerLine] = await until("the public server to listen", () =>
        server.lines.length >= 3 && server.lines.slice(0, 3))
    assert(renetLine.endsWith(" renet") && wsLine.endsWith(" admitted-ws") && issuerLine.endsWith(" issuer"),
        `unexpected listening lines: ${renetLine} / ${wsLine} / ${issuerLine}`)
    const ws = wsLine.split(" ")[1]
    const issuer = issuerLine.split(" ")[1]

    const browser = await open(context, `?server=ws://${ws}&issuer=http://${issuer}&room=1&name=web`)
    const own = () => browser.view()?.players.web
    await until("the ticketed browser player to join", () => browser.view()?.status === "Playing" && own()?.own, 60_000)

    const held = new Set()
    const from = { ...own() }
    await hold(browser.page, held, ["d"])
    await until("D to move the player right", () => own().x > from.x + 40)
    await hold(browser.page, held, [])

    const bot = start("net_game_client", [
        "--headless", "--transport", "renet", "--issuer", `http://${issuer}`, "--room-id", "1",
        "--name", "desktop", "--bot", "--until-coins", `${COINS}`, "--seconds", "90",
    ])
    let done = false
    bot.exit.then(() => { done = true })
    let final
    const deadline = Date.now() + 90_000
    while (!done) {
        assert(Date.now() < deadline, "the ticketed coins to be collected")
        const view = browser.view()
        const { web, desktop } = view.players
        if (web && desktop && web.score + desktop.score === COINS) final = view
        const distance = (c) => Math.hypot(c.x - web.x, c.y - web.y)
        const coin = web && view.coins.toSorted((a, b) => distance(a) - distance(b))[0]
        const keys = []
        if (coin) {
            if (coin.x - web.x > 6) keys.push("d")
            if (web.x - coin.x > 6) keys.push("a")
            if (coin.y - web.y > 6) keys.push("w")
            if (web.y - coin.y > 6) keys.push("s")
        }
        await hold(browser.page, held, keys)
        await sleep(100)
    }
    await hold(browser.page, held, [])
    assert(await bot.exit === 0, `the renet bot to succeed: ${bot.lines}`)
    assert(final, "the browser to see all coins collected in ticket mode")

    const atBot = Object.fromEntries(bot.lines.filter((l) => l.startsWith("player ")).map((l) =>
        [l.match(/name=(\S+)/)[1], +l.match(/score=(\d+)/)[1]]))
    const counted = { desktop: 0, web: 0 }
    for (const line of server.lines.filter((l) => l.startsWith("coin "))) {
        counted[line.match(/name=(\S+)/)[1]] = +line.match(/score=(\d+)/)[1]
    }
    assert(counted.desktop === atBot.desktop && counted.web === atBot.web, "renet bot to agree with server")
    assert(counted.desktop === final.players.desktop.score && counted.web === final.players.web.score, "browser to agree with server")
    assert(counted.desktop + counted.web === COINS, `${COINS} coins`)
    assert(!browser.log.join("\n").includes(keyHex), "server key must never appear in browser console")
    assert(!server.lines.join("\n").includes(keyHex), "server key must never appear in server stdout")
}

async function refusedTicketAndRetry(context, _name) {
    const keyHex = randomBytes(32).toString("hex")
    const server = start(
        "net_game_server",
        [
            "--public",
            "--renet-listen", "127.0.0.1:0",
            "--ws-listen", "127.0.0.1:0",
            "--issuer-listen", "127.0.0.1:0",
            "--key-env", "NET_GAME_WEB_KEY",
            "--origin", origin,
            "--room-id", "1",
            "--seconds", "90",
        ],
        { NET_GAME_WEB_KEY: keyHex },
    )
    const [, wsLine, issuerLine] = await until("the public server to listen", () =>
        server.lines.length >= 3 && server.lines.slice(0, 3))
    const ws = wsLine.split(" ")[1]
    const issuer = issuerLine.split(" ")[1]
    const fakeTicket = Buffer.alloc(32, 7).toString("base64")
    let issueCalls = 0
    await context.route(`http://${issuer}/issue`, async (route) => {
        issueCalls++
        if (issueCalls === 1) {
            await route.fulfill({
                status: 200,
                contentType: "application/json",
                headers: { "Access-Control-Allow-Origin": origin, "Cache-Control": "no-store" },
                body: JSON.stringify({ kind: "ws", ticket_b64: fakeTicket, account_id: 1, room_id: 1, expires_at: 9999999999 }),
            })
        } else {
            await route.continue()
        }
    })

    const browser = await open(context, `?server=ws://${ws}&issuer=http://${issuer}&room=1&name=retryer`)
    const status = browser.page.getByRole("status")
    await status.getByText(/Admission refused: invalid ticket/).waitFor({ timeout: 60_000 })
    const retry = browser.page.getByRole("button", { name: "Retry now" })
    await retry.waitFor()
    await retry.click()
    await until("Retry to fetch a fresh ticket and join", () => browser.view()?.status === "Playing" && browser.view()?.players.retryer?.own, 30_000)
    assert(issueCalls >= 2, `expected Retry to fetch a fresh ticket (saw ${issueCalls} request(s))`)
    assert(!browser.log.join("\n").includes(fakeTicket), "raw ticket must never appear in browser console")
    assert(!browser.log.join("\n").includes(keyHex), "server key must never appear in browser console")
}

const scenarios = {
    "a browser player and a native bot play on one server": play,
    "a browser player with a ticket and a native renet bot play in the same room": playWithTickets,
    "a refused ticket shows a readable message and Retry fetches a fresh one": refusedTicketAndRetry,
    "an unreachable server is said so, and Retry connects once it is there": offline,
    "a game framed by another site joins and moves with the keyboard": inFrame,
    async "without ?server the page's host is used"(context) {
        const browser = await open(context, "")
        await until("the default address", () => browser.log.some((l) => l.includes("net_game server=ws://localhost:7777")), 60_000)
    },
}

const LAUNCH = {
    chromium: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"] },
    // headless Firefox has no WebGL: run it in a window (xvfb-run)
    firefox: { headless: !process.env.DISPLAY, firefoxUserPrefs: { "webgl.force-enabled": true } },
}
const wanted = process.argv.slice(2)
let failures = 0
for (const name of wanted.length ? wanted : ["chromium", "firefox"]) {
    const browser = await playwright[name].launch(LAUNCH[name])
    console.log(`\n${name} ${browser.version()}`)
    for (const [title, scenario] of Object.entries(scenarios)) {
        const context = await browser.newContext({ viewport: { width: 960, height: 720 } })
        const log = []
        context.on("console", (m) => log.push(`${m.type()}: ${m.text()}`))
        try {
            await scenario(context, name)
            console.log(`  ok    ${title}`)
        } catch (e) {
            failures++
            console.log(`  FAIL  ${title}: ${e.message}`)
            console.log(log.slice(-15).map((l) => `        ${l.slice(0, 300)}`).join("\n"))
        } finally {
            await context.close()
            children.forEach((c) => c.kill())
        }
    }
    await browser.close()
}
site.close()
host.close()
console.log(failures ? `\n${failures} failed` : "\nall passed")
process.exit(failures ? 1 : 0)
