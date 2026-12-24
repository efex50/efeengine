// From the previous service worker and page (previous/, templates/web as of commit 3505cbc) to the
// current ones. That page does not boot the platform stores, so it cannot save by itself: the
// setting is written by the current page before, and has to survive the whole way.
import { readFile, rm, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { check, fetchText, here, openMenu, ready, soundLabel, state, toggleSound, withSite } from "./lib.mjs"
import { deploy, readManifest } from "./site.mjs"

export const upgrade = (opts) => withSite("upgrade from the previous worker", opts, { "assets/e2e.txt": "current" },
    async ({ context, server, work, logs, shot }) => {
        const current = {}
        for (const file of ["sw.js", "main.js", "boot.js"]) current[file] = await readFile(join(work, file), "utf8")
        const crate = current["main.js"].match(/"\.\/pkg\/([^"/]+)\.js"/)[1]

        const seed = await context.newPage()
        await openMenu(seed, server.url)
        await toggleSound(seed, logs)
        await seed.evaluate(async () => {
            await (await navigator.serviceWorker.getRegistration()).unregister()
            for (const name of await caches.keys()) await caches.delete(name)
        })
        await seed.close()

        /** Puts another template's scripts on the server, stamped with the build they are part of. */
        const publish = async (files, marker) => {
            const build = (await readManifest(work)).build_hash
            const sw = files["sw.js"].replace(/(const BUILD_HASH = )"[^"]*"/, `$1"${build}"`)
            return deploy(work, { ...files, "sw.js": sw, "assets/e2e.txt": marker })
        }
        const previous = {}
        for (const file of ["sw.js", "main.js"]) {
            previous[file] = (await readFile(join(here, "previous", file), "utf8")).replaceAll("{{CRATE}}", crate)
        }
        await rm(join(work, "boot.js"))
        const old = await publish(previous, "old")

        const tabA = await context.newPage()
        await tabA.goto(server.url)
        await ready(tabA)
        const cacheNames = () => tabA.evaluate(async () => (await caches.keys()).filter((n) => n.startsWith("efe-app")))
        check("the previous worker serves the previous build",
            JSON.stringify(await cacheNames()) === JSON.stringify([`efe-app-${old}`]), (await cacheNames()).join(", "))
        const tabB = await context.newPage()
        await tabB.goto(server.url)
        await ready(tabB)
        await tabB.click("#start")

        const next = await publish(current, "new")
        await tabA.evaluate(async () => (await navigator.serviceWorker.getRegistration()).update())
        await tabA.waitForFunction(() => window.__efePwa.hasUpdate(), null, { timeout: 60000 })
        check("while the update waits, the old pages still get the old files",
            await fetchText(tabA, "assets/e2e.txt") === "old" && await fetchText(tabB, "assets/e2e.txt") === "old")

        // The previous page reloads every tab of the app once the new worker takes over.
        const reloaded = [tabA, tabB].map((tab) => tab.waitForEvent("load", { timeout: 60000 }))
        await tabA.click("#pwa-reload")
        await Promise.all(reloaded)
        for (const [label, tab] of [["first", tabA], ["second", tabB]]) {
            await ready(tab)
            const s = await state(tab)
            const scripts = [await fetchText(tab, "main.js"), await fetchText(tab, "boot.js")]
            check(`the ${label} tab is on the new build only`,
                s.build === next && s.offline && s.isolated && await fetchText(tab, "assets/e2e.txt") === "new"
                && JSON.parse(await fetchText(tab, "asset-manifest.json")).build_hash === next
                && scripts[0] === current["main.js"] && scripts[1] === current["boot.js"], JSON.stringify(s))
        }
        await tabA.waitForFunction(async () => (await caches.keys()).filter((n) => n.startsWith("efe-app")).length === 1,
            null, { timeout: 30000 }).catch(() => {})
        const names = await cacheNames()
        check("the previous worker's cache is gone", names.length === 1 && names[0].startsWith("efe-app:")
            && names[0].endsWith(next), names.join(", "))

        await tabA.click("#start")
        const label = await soundLabel(tabA)
        await tabA.screenshot({ path: shot("upgraded") })
        check("the saved setting is kept", label === "Sound: Off", label)
        await server.down()
        check("and the new build works offline with it", await openMenu(tabA) === "Sound: Off"
            && (await state(tabA)).build === next)
    })
