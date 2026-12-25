// From the previous service worker and page (previous/, templates/web as of commit 3505cbc) to the
// current ones. That page does not boot the platform stores, so it cannot save by itself: the
// setting is written by the current page before, and has to survive the whole way.
import { cp, readFile, readdir, rm } from "node:fs/promises"
import { join } from "node:path"
import { check, fetchText, here, openMenu, ready, soundLabel, state, toggleSound, withSite } from "./lib.mjs"
import { deploy, readManifest } from "./site.mjs"

export const upgrade = (opts) => withSite("upgrade from the previous worker", opts, { "assets/e2e.txt": "current" },
    async ({ context, server, work, logs, shot }) => {
        const current = {}
        const added = ["pwa.js", "variant.js", "embed.js", "host.js"] // the previous build has none
        for (const file of ["sw.js", "main.js", "boot.js", ...added]) current[file] = await readFile(join(work, file), "utf8")
        const crate = (await readdir(join(work, "pkg/mt"))).find((f) => f.endsWith("_bg.wasm")).replace("_bg.wasm", "")

        const seed = await context.newPage()
        await openMenu(seed, server.url)
        await toggleSound(seed, logs)
        await seed.evaluate(async () => {
            await (await navigator.serviceWorker.getRegistration()).unregister()
            for (const name of await caches.keys()) await caches.delete(name)
        })
        await seed.close()

        const packages = `${work}-pkg`
        await rm(packages, { recursive: true, force: true })
        await cp(join(work, "pkg"), packages, { recursive: true })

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
        // The previous layout: one threaded package, directly in pkg/.
        for (const file of ["boot.js", ...added]) await rm(join(work, file))
        await rm(join(work, "pkg"), { recursive: true })
        await cp(join(packages, "mt"), join(work, "pkg"), { recursive: true })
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

        await rm(join(work, "pkg"), { recursive: true })
        await cp(packages, join(work, "pkg"), { recursive: true })
        server.log.length = 0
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

        // Several tabs reporting in at once clean up side by side. A cleanup must not bring back a
        // cache another one just deleted: empty, it would not be recognized as ours ever again.
        const left = await tabA.evaluate(async () => {
            const legacy = async () => (await caches.keys()).filter((n) => n.startsWith("efe-app-leftover"))
            for (let i = 0; i < 20; i++) {
                await (await caches.open(`efe-app-leftover${i}`)).put(".efe-owner", new Response(""))
            }
            // Staggered, so that some are still looking while others delete.
            await Promise.all(Array.from({ length: 40 }, (_, i) => new Promise((done) => setTimeout(() => {
                const channel = new MessageChannel()
                channel.port1.onmessage = done
                navigator.serviceWorker.controller.postMessage({ type: "efe-hello" }, [channel.port2])
            }, i * 5))))
            // The replies come before the cleanups.
            await new Promise((done) => setTimeout(done, 5000))
            const names = await legacy()
            const entries = []
            for (const name of names) entries.push(`${name}: ${(await (await caches.open(name)).keys()).length}`)
            return entries
        })
        check("cleanups side by side bring no deleted cache back", left.length === 0, left.join(", "))

        await tabA.click("#start")
        const label = await soundLabel(tabA)
        await tabA.screenshot({ path: shot("upgraded") })
        check("the saved setting is kept", label === "Sound: Off", label)
        const single = server.log.filter((p) => p.startsWith("pkg/st/"))
        check("the update never downloads the single-threaded package", single.length === 0, single.join(", "))
        await server.down()
        check("and the new build works offline with it", await openMenu(tabA) === "Sound: Off"
            && (await state(tabA)).build === next)
    })
