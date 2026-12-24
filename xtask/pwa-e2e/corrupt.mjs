// An update with a damaged or cut off file must leave the running version alone.
import { readFile } from "node:fs/promises"
import { join } from "node:path"
import { check, errorText, fetchText, openMenu, state, toggleSound, tryUpdate, withSite } from "./lib.mjs"
import { deploy, readManifest } from "./site.mjs"

/** An empty custom section "e2e": another hash, the same program. */
const SECTION = Buffer.from([0, 5, 3, 0x65, 0x32, 0x65, 0x78])

export const corrupt = (opts) => withSite("damaged update", opts, { "assets/e2e.txt": "build one" },
    async ({ context, server, work, first, logs, shot }) => {
        const page = await context.newPage()
        await openMenu(page, server.url)
        await toggleSound(page, logs)

        const wasm = Object.keys((await readManifest(work)).files).find((p) => p.endsWith(".wasm") && !p.startsWith("pkg/st/"))
        const second = await deploy(work, {
            [wasm]: Buffer.concat([await readFile(join(work, wasm)), SECTION]),
            "assets/e2e.txt": "build two",
        })

        for (const fault of ["corrupt", "truncate"]) {
            server.faults.set(wasm, fault)
            server.log.length = 0
            const end = await tryUpdate(page)
            check(`a ${fault === "corrupt" ? "corrupted" : "truncated"} wasm: the new worker is discarded`,
                end === "redundant" && server.log.includes(wasm), end)
            const label = await openMenu(page)
            const s = await state(page)
            check("the old version keeps running, with its files and the setting",
                s.build === first && s.offline && !s.update && label === "Sound: Off" && !await errorText(page)
                && await fetchText(page, "assets/e2e.txt") === "build one" && s.caches.length === 1, JSON.stringify(s))
        }
        await page.screenshot({ path: shot("damaged") })

        await server.down()
        check("also offline", await openMenu(page) === "Sound: Off" && (await state(page)).build === first)
        await server.up()

        server.faults.clear()
        const end = await tryUpdate(page)
        check("once the server is repaired the update installs", end === "installed", end)
        await Promise.all([page.waitForEvent("load", { timeout: 60000 }), page.click("#pwa-reload")])
        await page.waitForSelector("#start:not([hidden])", { timeout: 120000 })
        check("and runs", (await state(page)).build === second)
    })
