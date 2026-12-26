// A host on which sw.js cannot install: the page is isolated by coi-serviceworker.min.js instead,
// until sw.js installs. Also where it must stay out of the way: a healthy build, a broken update,
// the switch, and a game embedded in a page that is not isolated.
import { cp, mkdir, readFile, rm, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { check, errorText, out, ready, startGame, state, tryUpdate, withSite } from "./lib.mjs"
import { serve } from "./server.mjs"
import { builtVariants, deploy, threadsOnly } from "./site.mjs"

const FALLBACK = "coi-serviceworker.min.js"
const EXTRA = { "assets/e2e.txt": "build one" }

/** Counts the documents each origin loads in a tab (frames included). */
const countLoads = () => sessionStorage.setItem("e2e-loads", Number(sessionStorage.getItem("e2e-loads") || 0) + 1)
const loads = (frame) => frame.evaluate(() => Number(sessionStorage.getItem("e2e-loads")))

const worker = (frame) => frame.evaluate(async () => {
    const reg = await navigator.serviceWorker.getRegistration()
    return reg?.active?.scriptURL.split("/").pop() ?? null
})

export async function fallback(opts) {
    /** A fresh copy of the build and a browser that has never seen it. `damage(work)` breaks it. */
    const site = (title, damage, scenario) => withSite(title, opts, EXTRA, async (s) => {
        await damage(s.work)
        await s.context.addInitScript(countLoads)
        await scenario({ ...s, page: await s.context.newPage() })
    })

    let healthy = 0
    await site("fallback: healthy build", async () => {}, async ({ page, server }) => {
        await page.goto(server.url)
        await ready(page)
        healthy = await loads(page)
        await page.reload()
        await ready(page)
        check("sw.js isolates and the fallback is never fetched",
            await worker(page) === "sw.js" && (await state(page)).isolated && !server.log.includes(FALLBACK), `${healthy} loads`)
    })

    const BROKEN = [
        ["a file answers 404", "assets/e2e.txt: 404", (work) => rm(join(work, "assets/e2e.txt"))],
        ["a file differs from its hash", "assets/e2e.txt: content does not match",
            (work) => writeFile(join(work, "assets/e2e.txt"), "rewritten by the host")],
        ["asset-manifest.json is missing", "asset-manifest.json: 404", (work) => rm(join(work, "asset-manifest.json"))],
    ]
    for (const [title, reason, damage] of BROKEN) {
        await site(`fallback: ${title}`, damage, async ({ context, page, server, work, logs, shot }) => {
            await page.goto(server.url)
            await ready(page)
            const s = await state(page)
            check("the fallback isolates the page, no offline bundle",
                await worker(page) === FALLBACK && s.isolated && s.controlled && !s.offline && !s.bootOffline, JSON.stringify(s))
            const count = await loads(page)
            check("at most one reload more than a healthy first visit", count <= healthy + 1, `${count} loads, healthy ${healthy}`)
            const warnings = () => logs.filter((l) => l.startsWith("warning: sw: sw.js failed to install"))
            for (let i = 0; i < 100 && !warnings().length; i++) await page.waitForTimeout(100)
            check("one warning names the reason", warnings().length === 1 && warnings()[0].includes(reason), warnings().join(" | "))
            await startGame(page, shot("fallback"), logs)
            check("with several worker threads", page.workers().length > 1, `${page.workers().length} workers`)

            // ---- repaired: build the site again
            await cp(opts.dist, work, { recursive: true })
            await deploy(work, EXTRA)
            await page.reload()
            await ready(page)
            const waiting = () => page.evaluate(async () => (await navigator.serviceWorker.getRegistration()).waiting?.state)
            for (let i = 0; i < 600 && await waiting() !== "installed"; i++) await page.waitForTimeout(100)
            await page.reload()
            await ready(page)
            check("with the tab still open sw.js waits, without an update prompt, and reloads work",
                await worker(page) === FALLBACK && !(await state(page)).update && (await state(page)).isolated)

            // ---- next visit
            await page.close()
            await new Promise((r) => setTimeout(r, 3000))
            page = await context.newPage()
            await page.goto(server.url)
            await ready(page)
            const taken = { worker: await worker(page), update: (await state(page)).update, error: await errorText(page) }
            check("on the next visit sw.js has taken over",
                taken.worker === "sw.js" && !taken.update && !taken.error, JSON.stringify(taken))
            await server.down()
            await page.reload()
            await ready(page)
            const offline = await state(page)
            check("and the game works offline", offline.isolated && offline.offline && offline.bootOffline, JSON.stringify(offline))
            await startGame(page, shot("repaired-offline"), logs)
        })
    }

    await site("fallback: broken update of an installed build", async () => {}, async ({ page, server, work, first }) => {
        await page.goto(server.url)
        await ready(page)
        await deploy(work, { "assets/e2e.txt": "build two" })
        await rm(join(work, "assets/e2e.txt"))
        const end = await tryUpdate(page)
        await page.reload()
        await ready(page)
        const s = await state(page)
        check("the old sw.js and its build stay",
            end === "redundant" && await worker(page) === "sw.js" && s.build === first && s.offline && !server.log.includes(FALLBACK),
            `${end} ${JSON.stringify(s)}`)
    })

    async function switchOff(work) {
        const index = join(work, "index.html")
        await writeFile(index, (await readFile(index, "utf8")).replace("<body>", '<body data-coi-fallback="off">'))
        await deploy(work, {})
    }

    const missing = (work) => rm(join(work, "assets/e2e.txt"))
    // The error screens are for a build that cannot run without threads.
    const single = (await builtVariants(opts.dist)).includes("st")
    const mtOnly = (damage) => async (work) => { if (single) await threadsOnly(work); await damage(work) }
    if (single) {
        const offByAttribute = async (work) => { await switchOff(work); await missing(work) }
        for (const [title, damage] of [["switched off", offByAttribute], ["both workers fail", async (work) => {
            await missing(work)
            await rm(join(work, FALLBACK))
        }]]) {
            await site(`fallback: ${title}, with a single-threaded package`, damage, async ({ page, server, logs, shot }) => {
                await page.goto(server.url)
                await ready(page)
                await page.waitForTimeout(2000) // a reload loop would show by now
                check("the single-threaded package runs, without a reload",
                    await page.evaluate(() => window.__efeVariant.variant) === "st" && await loads(page) === 1
                    && !server.log.some((p) => p.startsWith("pkg/mt/")), `${await loads(page)} loads`)
                await startGame(page, shot("single"), logs)
            })
        }
    }
    const switchedOff = async (work) => {
        await switchOff(work)
        await missing(work)
    }

    /** The error screen's text, once it shows. */
    async function failure(frame) {
        await frame.waitForSelector("#error:not([hidden])", { timeout: 120000 })
        await frame.waitForTimeout(3000) // a reload loop would show by now
        return errorText(frame)
    }

    await site("fallback: switched off", mtOnly(switchedOff), async ({ page, server }) => {
        await page.goto(server.url)
        const error = await failure(page)
        check("the isolation error shows and the fallback is not fetched",
            error.includes("not cross-origin isolated") && error.includes("service worker could not add them")
            && !error.includes(FALLBACK) && !server.log.includes(FALLBACK), error)
    })

    const both = async (work) => { await missing(work); await rm(join(work, FALLBACK)) }
    await site("fallback: both workers fail", mtOnly(both), async ({ page, server }) => {
        await page.goto(server.url)
        const error = await failure(page)
        check("the error screen names both reasons, without a reload",
            error.includes("sw.js: assets/e2e.txt: 404") && error.includes(`${FALLBACK}: `) && await loads(page) === 1, error)
    })

    // ---- embedded: the parent is another origin and sends no headers
    const parentRoot = join(out, `parent-${opts.name}`)
    for (const [title, damage, expected] of [["embedded", async () => {}, 2], ["embedded with a broken build", missing, 1]]) {
        await site(`fallback: ${title}`, mtOnly(damage), async ({ page, server }) => {
            await mkdir(parentRoot, { recursive: true })
            await writeFile(join(parentRoot, "index.html"),
                `<!DOCTYPE html><iframe allow="cross-origin-isolated" width="800" height="500" src="${server.url}"></iframe>`)
            const parent = await serve(parentRoot)
            try {
                await page.goto(parent.url.replace("localhost", "127.0.0.1"))
                const frame = await (await page.waitForSelector("iframe")).contentFrame()
                const error = await failure(frame)
                const count = await loads(frame)
                check("a clear reason, no reload loop and no fallback",
                    error.includes("embedded in a page that is not cross-origin isolated")
                    && count <= expected && !server.log.includes(FALLBACK), `${count} loads: ${error}`)
            } finally {
                await parent.down()
            }
        })
    }
}
