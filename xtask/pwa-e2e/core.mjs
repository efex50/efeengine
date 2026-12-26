// A first visit, installability, offline reload, a delta update with two tabs, and the message of a
// page that cannot be isolated.
import { readFile } from "node:fs/promises"
import { join } from "node:path"
import { check, fetchText, here, ready, startGame, state, withSite } from "./lib.mjs"
import { builtVariants, deploy, readManifest, threadsOnly } from "./site.mjs"

// Content the boot preload has to pick up, added to the copy so that every example has some.
const EXTRA = {
    "scenes/e2e level.ron": "Scene(format: 1, name: \"e2e\")\n",
    "prefabs/E2e.ron": "Prefab(format: 1)\n",
    "scripts/e2e.efvm": "efvm",
    "mods/e2e.efmod": "efmod",
    "assets/e2e.txt": "build one",
}

/** The site carries the project file's names, colors and icon, not the template's. */
async function branded(page, work, { name, shortName, themeColor, orientation }) {
    const m = await page.evaluate(async () => (await fetch("manifest.webmanifest")).json())
    const meta = await page.evaluate(() => [document.title, document.querySelector("meta[name=theme-color]").content])
    check("manifest and page carry the project file's branding",
        m.name === name && m.short_name === shortName && m.theme_color === themeColor && m.orientation === orientation
        && meta[0] === name && meta[1] === themeColor, JSON.stringify({ ...m, icons: undefined, meta }))
    const template = join(here, "../../templates/web/icons")
    const same = []
    for (const icon of ["icon-192.png", "icon-512.png", "icon-maskable-512.png", "apple-touch-icon.png"]) {
        if ((await readFile(join(work, "icons", icon))).equals(await readFile(join(template, icon)))) same.push(icon)
    }
    check("its icons come from the project's icon", same.length === 0, same.join(", "))
}

/** Startup content reaches the game: through window.__efeBoot, or through the platform boot. */
async function preloadCheck(page, work) {
    const platform = await page.evaluate(() => window.__efePlatform ?? null)
    if (platform) {
        check("the platform booted on the offline copy and took the preloaded files",
            platform.backend === "Pwa" && platform.offlineBundle && await page.evaluate(() => window.__efeBoot.take() === null),
            JSON.stringify(platform))
        return
    }
    const boot = await page.evaluate(() => {
        const files = window.__efeBoot.take()
        const text = (p) => new TextDecoder().decode(files.get(p))
        return { paths: [...files.keys()].sort(), scene: text("scenes/e2e level.ron"), again: window.__efeBoot.take() }
    })
    const wanted = Object.keys((await readManifest(work)).files).filter((p) => /^(scenes|prefabs)\/|^scripts\/.*\.efvm$|^mods\/.*\.efmod$/.test(p)).sort()
    check("boot preload holds scenes, prefabs, .efvm and .efmod, once",
        JSON.stringify(boot.paths) === JSON.stringify(wanted) && boot.scene === EXTRA["scenes/e2e level.ron"] && boot.again === null,
        boot.paths.join(", "))
}

export const core = (opts, branding) => withSite("install, offline, update", opts, EXTRA, async ({ browser, context, server, work, first, logs, shot }) => {
    const tabA = await context.newPage()

    // ---- first visit
    await tabA.goto(server.url)
    await ready(tabA)
    let s = await state(tabA)
    check("service worker controls the page and it is cross-origin isolated", s.controlled && s.isolated, JSON.stringify(s))
    check("complete offline bundle reported", s.offline && s.bootOffline && s.build === first)
    const unused = server.log.filter((p) => p.startsWith("pkg/st/"))
    check("a visitor of an isolated page never downloads the single-threaded package", unused.length === 0, unused.join(", "))
    await installability(tabA, opts.name, await readManifest(work))
    if (branding) await branded(tabA, work, branding)
    await preloadCheck(tabA, work)
    await startGame(tabA, shot("first"), logs)

    // ---- offline
    await server.down()
    await tabA.reload()
    await ready(tabA)
    s = await state(tabA)
    check("offline reload boots the engine, isolated", s.isolated && s.offline && s.build === first, JSON.stringify(s))
    await startGame(tabA, shot("offline"), logs)
    await server.up()

    // ---- update with two tabs
    await tabA.reload()
    await ready(tabA)
    const tabB = await context.newPage()
    await tabB.goto(server.url)
    await ready(tabB)
    await tabB.evaluate(() => { window.__marker = 1 })
    server.log.length = 0
    const second = await deploy(work, { "assets/e2e.txt": "build two" })
    await tabA.evaluate(async () => (await navigator.serviceWorker.getRegistration()).update())
    await tabA.waitForFunction(() => window.__efePwa.hasUpdate(), null, { timeout: 60000 })
    const downloaded = [...new Set(server.log)].sort()
    check("the update downloads only what changed",
        JSON.stringify(downloaded) === JSON.stringify(["asset-manifest.json", "assets/e2e.txt", "sw.js"]), downloaded.join(", "))
    const active = JSON.parse(await fetchText(tabA, "asset-manifest.json"))
    check("while the update waits, pages get the active build's manifest and files",
        active.build_hash === first && await fetchText(tabA, "assets/e2e.txt") === "build one")

    await tabA.evaluate(() => { window.__marker = 1 })
    await Promise.all([tabA.waitForEvent("load", { timeout: 60000 }), tabA.click("#pwa-reload")])
    await ready(tabA)
    s = await state(tabA)
    check("applying the update reloads that tab into the new build",
        s.build === second && s.offline && s.isolated && await fetchText(tabA, "assets/e2e.txt") === "build two", JSON.stringify(s))
    await tabB.waitForFunction(() => window.__efePwa.hasUpdate(), null, { timeout: 30000 })
    const b = await state(tabB)
    check("the other tab keeps running the old build and offers the reload",
        await tabB.evaluate(() => window.__marker === 1) && b.build === first && b.caches.length === 2
        && await fetchText(tabB, "assets/e2e.txt") === "build one"
        && JSON.parse(await fetchText(tabB, "asset-manifest.json")).build_hash === first, JSON.stringify(b))
    await startGame(tabB, shot("old-tab"), logs)

    await tabB.reload()
    await ready(tabB)
    await tabB.waitForFunction(async () => (await caches.keys()).filter((n) => n.startsWith("efe-app")).length === 1, null, { timeout: 30000 })
        .catch(() => {})
    s = await state(tabB)
    check("after it reloads it has the new build and the old cache is gone",
        s.build === second && s.caches.length === 1 && s.caches[0].endsWith(second), JSON.stringify(s.caches))

    await server.down()
    await tabB.reload()
    await ready(tabB)
    s = await state(tabB)
    check("the new build boots offline", s.build === second && s.isolated && await fetchText(tabB, "assets/e2e.txt") === "build two")
    await server.up()

    // ---- an update nobody clicks: the next load takes it, before the game starts
    await tabA.reload()
    await ready(tabA)
    await tabB.reload()
    await ready(tabB)
    await tabB.evaluate(() => { window.__marker = 1 })
    const third = await deploy(work, { "assets/e2e.txt": "build three" })
    await tabA.evaluate(async () => (await navigator.serviceWorker.getRegistration()).update())
    await tabA.waitForFunction(() => window.__efePwa.hasUpdate(), null, { timeout: 60000 })
    await tabA.reload()
    await tabA.waitForFunction((build) => window.__efePwa?.buildHash() === build, third, { timeout: 60000 }).catch(() => {})
    await ready(tabA)
    s = await state(tabA)
    check("a plain reload brings the downloaded update without a click",
        s.build === third && !s.update && s.offline && s.isolated && await fetchText(tabA, "assets/e2e.txt") === "build three", JSON.stringify(s))
    check("the game in the other tab is not interrupted by it",
        await tabB.evaluate(() => window.__marker === 1) && (await state(tabB)).build === second)
    await startGame(tabA, shot("auto-update"), logs)

    // ---- no isolation possible: the single-threaded package, where the build has one
    if ((await builtVariants(work)).includes("st")) {
        const single = await browser.newContext({ serviceWorkers: "block" })
        const page = await single.newPage()
        server.log.length = 0
        await page.goto(server.url)
        await ready(page)
        check("without isolation the page runs the single-threaded package and never asks for the other",
            await page.evaluate(() => window.__efeVariant.variant === "st" && !window.__efeVariant.shared && !self.crossOriginIsolated)
            && !server.log.some((p) => p.startsWith("pkg/mt/")), server.log.filter((p) => p.startsWith("pkg/")).join(", "))
        await startGame(page, shot("single"), logs)
        await single.close()
        await threadsOnly(work)
    }

    // ---- no isolation possible and only the threaded package: an actionable message
    const bare = await browser.newContext({ serviceWorkers: "block" })
    const page = await bare.newPage()
    await page.goto(server.url)
    await page.waitForSelector("#error:not([hidden])", { timeout: 30000 })
    const text = await page.textContent("#error")
    check("without isolation the page says what to fix",
        text.includes("not cross-origin isolated") && text.includes("Cross-Origin-Embedder-Policy"))
    await bare.close()
})

async function installability(page, name, manifest) {
    const link = await page.evaluate(() => document.querySelector("link[rel=manifest]")?.href)
    const m = await page.evaluate(async (u) => (await fetch(u)).json(), link)
    const icons = await page.evaluate(async (list) => Promise.all(list.map(async (i) => {
        const bitmap = await createImageBitmap(await (await fetch(i.src)).blob())
        return `${bitmap.width}x${bitmap.height}` === i.sizes
    })), m.icons)
    check("manifest is complete and its icons have the declared sizes",
        !!(m.name && m.short_name && m.start_url && m.display) && icons.every(Boolean)
        && ["192x192", "512x512"].every((s) => m.icons.some((i) => i.sizes === s)) && m.icons.some((i) => i.purpose === "maskable"),
        `name "${m.name}", display ${m.display}`)
    if (name === "chromium") {
        const cdp = await page.context().newCDPSession(page)
        const { errors } = await cdp.send("Page.getAppManifest")
        const { installabilityErrors } = await cdp.send("Page.getInstallabilityErrors")
        check("Chromium parses the manifest without errors", errors.length === 0, JSON.stringify(errors))
        // Playwright contexts are incognito-like; that alone is reported as an installability error.
        const real = installabilityErrors.filter((e) => e.errorId !== "in-incognito")
        check("Chromium reports no installability errors", real.length === 0, JSON.stringify(installabilityErrors))
        await cdp.detach()
    }
    const unused = new Set(manifest.variants?.st ?? [])
    const wanted = Object.keys(manifest.files).filter((path) => !unused.has(path))
    check("every common and threaded file is precached", await page.evaluate(async (paths) => {
        for (const path of paths) {
            const url = new URL(path.split("/").map(encodeURIComponent).join("/"), location.href)
            if (!await caches.match(url.href)) return false
        }
        return true
    }, wanted), `${wanted.length} files`)
    const extra = await page.evaluate(async (paths) => {
        const out = []
        for (const path of paths) if (await caches.match(new URL(path, location.href).href)) out.push(path)
        return out
    }, [...unused])
    check("and nothing of the single-threaded package", extra.length === 0, extra.join(", "))
}
