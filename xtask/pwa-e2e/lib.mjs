// What the scenarios share: the site copy and its server, the browser, and page helpers.
import { cp, mkdir, rm } from "node:fs/promises"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import playwright from "playwright-core"
import { serve } from "./server.mjs"
import { deploy } from "./site.mjs"

export const here = dirname(fileURLToPath(import.meta.url))
/** `PWA_OUT=NAME` separates runs at the same time. */
export const out = join(here, "out", process.env.PWA_OUT ?? "")

export const LAUNCH = {
    chromium: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"] },
    firefox: { firefoxUserPrefs: { "webgl.force-enabled": true } },
}

export let failed = 0
export function check(name, ok, detail = "") {
    if (!ok) failed++
    console.log(`  ${ok ? "PASS" : "FAIL"}  ${name}${detail ? `  (${detail})` : ""}`)
}

/**
 * Runs `scenario` against a served copy of `dist` (with `extra` files deployed) in a fresh browser.
 * `scenario` gets `{ browser, context, server, work, first, logs, shot }`.
 */
export async function withSite(title, { name, dist, headed, label }, extra, scenario) {
    console.log(`\n${name}: ${title}`)
    const work = join(out, `site-${name}`)
    await rm(work, { recursive: true, force: true })
    await mkdir(out, { recursive: true })
    await cp(dist, work, { recursive: true })
    const first = await deploy(work, extra)
    const server = await serve(work)
    const browser = await playwright[name].launch({ headless: !headed, ...LAUNCH[name] })
    const logs = []
    try {
        const context = await browser.newContext({ viewport: { width: 960, height: 600 } })
        context.on("console", (m) => logs.push(`${m.type()}: ${m.text()}`))
        context.on("weberror", (e) => logs.push(`page error: ${e.error().message}`))
        const shot = (what) => join(out, `${name}-${label}-${what}.png`)
        await scenario({ browser, context, server, work, first, logs, shot })
        await context.close()
    } catch (e) {
        check("scenario completed", false, e.message)
        console.log(logs.slice(-20).map((l) => "      " + l).join("\n"))
    } finally {
        await browser.close()
        await server.down()
    }
}

export const errorText = (page) =>
    page.evaluate(() => (document.getElementById("error").hidden ? "" : document.getElementById("error").textContent))

/** Loads until the start panel (ready) or the error panel shows. */
export async function ready(page) {
    await page.waitForFunction(() => {
        const start = document.getElementById("start"), error = document.getElementById("error")
        return (start && !start.hidden) || (error && !error.hidden)
    }, null, { timeout: 120000 })
    const error = await errorText(page)
    if (error) throw new Error("error screen: " + error)
}

export const state = (page) => page.evaluate(async () => ({
    isolated: self.crossOriginIsolated,
    controlled: !!navigator.serviceWorker.controller,
    build: window.__efeBoot?.build ?? null,
    bootOffline: window.__efeBoot?.offlineBundle,
    offline: window.__efePwa.offlineBundle(),
    update: window.__efePwa.hasUpdate(),
    caches: (await caches.keys()).filter((n) => n.startsWith("efe-app")),
}))

export const fetchText = (page, path) => page.evaluate(async (p) => (await fetch(p)).text(), path)

/** Frames differ from a blank canvas: counts distinct colors of the screenshot. */
async function colors(page, png) {
    return page.evaluate(async (b64) => {
        const img = new Image()
        img.src = "data:image/png;base64," + b64
        await img.decode()
        const c = document.createElement("canvas")
        c.width = img.width
        c.height = img.height
        const g = c.getContext("2d")
        g.drawImage(img, 0, 0)
        const data = g.getImageData(0, 0, c.width, c.height).data
        const seen = new Set()
        for (let i = 0; i < data.length; i += 4 * 97) seen.add(data[i] << 16 | data[i + 1] << 8 | data[i + 2])
        return seen.size
    }, png.toString("base64"))
}

export async function startGame(page, shot, logs) {
    await page.click("#start")
    await page.waitForTimeout(4000)
    const png = await page.screenshot({ path: shot })
    const error = await errorText(page)
    const n = await colors(page, png)
    check("game starts and draws", !error && n > 2, error ? error.slice(0, 400) : `${n} colors, ${shot}`)
    if (error || n <= 2) console.log(logs.slice(-15).map((l) => "      " + l).join("\n"))
}

/** Asks the registration to update and resolves with how the new worker ended. */
export const tryUpdate = (page) => page.evaluate(async () => {
    const reg = await navigator.serviceWorker.getRegistration()
    return new Promise((resolve) => {
        const timer = setTimeout(() => resolve("timeout"), 60000)
        const done = (value) => { clearTimeout(timer); resolve(value) }
        reg.addEventListener("updatefound", () => {
            const worker = reg.installing
            const look = () => {
                if (["installed", "activated", "redundant"].includes(worker.state)) done(worker.state)
            }
            worker.addEventListener("statechange", look)
            look()
        }, { once: true })
        reg.update().catch((e) => done("update failed: " + e.message))
    })
})

// ---- ruin_blade's sound setting (examples/ruin_blade/src/settings.rs) ----

const soundButton = (page) => page.locator("#ui button:visible", { hasText: "Sound:" })

/** The label of the main menu's sound button. */
export async function soundLabel(page) {
    await soundButton(page).waitFor({ timeout: 60000 })
    return (await soundButton(page).textContent()).trim()
}

/** Loads the page, starts the game and returns the sound label it shows. */
export async function openMenu(page, url) {
    if (url) await page.goto(url)
    else await page.reload()
    await ready(page)
    await page.click("#start")
    return soundLabel(page)
}

/** Clicks the button and waits until the game reports the value as stored. */
export async function toggleSound(page, logs) {
    const from = logs.length
    await soundButton(page).click()
    for (let i = 0; i < 300; i++) {
        if (logs.slice(from).some((l) => l.includes("settings saved"))) return soundLabel(page)
        await page.waitForTimeout(100)
    }
    throw new Error("the setting was not saved:\n" + logs.slice(-10).join("\n"))
}
