// The real game's setting (examples/ruin_blade) over a reload, offline and an update.
import { check, openMenu, soundLabel, state, toggleSound, withSite } from "./lib.mjs"
import { deploy } from "./site.mjs"

export const saves = (opts) => withSite("saved setting: reload, offline, update", opts, { "assets/e2e.txt": "build one" },
    async ({ context, server, work, first, logs, shot }) => {
        const page = await context.newPage()
        check("a new player has sound on", await openMenu(page, server.url) === "Sound: On")
        check("the choice is stored", await toggleSound(page, logs) === "Sound: Off")
        check("it is there after a reload", await openMenu(page) === "Sound: Off")

        await server.down()
        check("and offline", await openMenu(page) === "Sound: Off")
        await toggleSound(page, logs)
        check("a change made offline survives an offline reload", await openMenu(page) === "Sound: On")
        await toggleSound(page, logs)
        await server.up()

        const second = await deploy(work, { "assets/e2e.txt": "build two" })
        await page.evaluate(async () => (await navigator.serviceWorker.getRegistration()).update())
        await page.waitForFunction(() => window.__efePwa.hasUpdate(), null, { timeout: 60000 })
        await Promise.all([page.waitForEvent("load", { timeout: 60000 }), page.click("#pwa-reload")])
        await page.waitForSelector("#start:not([hidden])", { timeout: 120000 })
        await page.click("#start")
        const label = await soundLabel(page)
        const s = await state(page)
        await page.screenshot({ path: shot("after-update") })
        check("after the update the new build has the setting",
            s.build === second && second !== first && label === "Sound: Off", `${label}, ${JSON.stringify(s)}`)
    })
