// Browser test of 9-slice panel images on the web (DOM) backend of `efeengine-ui`:
// builds examples/nine_slice_web.rs (headless Engine + WebBackend, no GPU) and runs
// checks at device scale factors 1 and 2 in Chromium and Firefox.
//
//   cd crates/ui/tests/web && npm install && node run.mjs [chromium|firefox ...]
//
// Environment variables:
//   UI_NO_BUILD=1      reuse the last build in target/ui-web-test
//   UI_SHOTS=DIR       directory for screenshots (default: target/ui-web-test-shots)
//   PLAYWRIGHT_CORE=P  path to an installed playwright-core folder (replaces node_modules)
//   CARGO_TARGET_DIR   cargo target directory (default: <repo>/target)
//   WASM_BINDGEN       wasm-bindgen CLI binary (default: wasm-bindgen)
import { execFileSync } from "node:child_process"
import { cpSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { createServer } from "node:http"
import { createRequire } from "node:module"
import { dirname, extname, join, normalize, resolve } from "node:path"
import { fileURLToPath } from "node:url"

const playwright = process.env.PLAYWRIGHT_CORE
    ? createRequire(import.meta.url)(resolve(process.env.PLAYWRIGHT_CORE))
    : await import("playwright-core")

const here = dirname(fileURLToPath(import.meta.url))
const root = join(here, "../../../..")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const site = join(target, "ui-web-test")
const shots = process.env.UI_SHOTS ?? join(target, "ui-web-test-shots")
const wasmBindgen = process.env.WASM_BINDGEN ?? "wasm-bindgen"

if (!process.env.UI_NO_BUILD) {
    execFileSync("cargo", [
        "build", "-p", "efeengine-ui", "--example", "nine_slice_web",
        "--target", "wasm32-unknown-unknown", "-Z", "build-std=panic_abort,std",
    ], { cwd: root, stdio: "inherit" })
    rmSync(site, { recursive: true, force: true })
    mkdirSync(site, { recursive: true })
    execFileSync(wasmBindgen, [
        "--target", "web", "--out-dir", join(site, "pkg"), "--out-name", "nine_slice_web",
        join(target, "wasm32-unknown-unknown/debug/examples/nine_slice_web.wasm"),
    ], { stdio: "inherit" })
    cpSync(join(here, "page"), site, { recursive: true })
}
mkdirSync(shots, { recursive: true })

const TYPES = {
    ".html": "text/html",
    ".js": "text/javascript",
    ".wasm": "application/wasm",
    ".json": "application/json",
}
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
    res.writeHead(200, {
        "Content-Type": TYPES[extname(path)] ?? "application/octet-stream",
        "Cache-Control": "no-store",
        // Required for shared memory wasm builds (.cargo/config.toml).
        "Cross-Origin-Opener-Policy": "same-origin",
        "Cross-Origin-Embedder-Policy": "require-corp",
    }).end(body)
})
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve))
const url = `http://localhost:${server.address().port}/`

// ---- constants matching examples/nine_slice_web.rs ----
const VIEWPORT = { width: 640, height: 360 }
const TOL = 8

const TL = [230, 40, 40]
const TR = [40, 220, 60]
const BL = [240, 150, 30]
const BR = [150, 50, 230]
const T_EVEN = [250, 250, 250]
const T_ODD = [25, 25, 25]
const B_EVEN = [245, 110, 190]
const B_ODD = [25, 65, 35]
const L_EVEN = [250, 220, 40]
const L_ODD = [30, 40, 90]
const R_EVEN = [40, 220, 230]
const R_ODD = [90, 30, 70]
const CENTER = [50, 100, 235]

const TL2 = [20, 200, 240]
const TR2 = [240, 230, 20]
const BL2 = [240, 40, 200]
const BR2 = [120, 240, 60]
const CENTER2 = [230, 100, 40]

const TL_H = [10, 245, 200]
const TR_H = [250, 120, 200]
const BL_H = [120, 200, 250]
const BR_H = [250, 240, 80]
const CENTER_H = [20, 180, 80]

const TL_L = [250, 180, 40]
const TR_L = [80, 200, 250]
const BL_L = [200, 80, 250]
const BR_L = [80, 250, 140]
const CENTER_L = [180, 40, 120]

const MINT_BG = [120, 240, 200]
const WHITE = [255, 255, 255]
const F_BG = [60, 60, 75]
const G_BG = [100, 100, 120]
const H_BG = [210, 60, 140]
const I_BG = [70, 70, 85]

const PANELS = {
    a: { x: 20, y: 20, w: 48, h: 32 },
    b: { x: 90, y: 20, w: 48, h: 32 },
    c: { x: 160, y: 20, w: 48, h: 32 },
    d: { x: 238, y: 20, w: 64, h: 48 },
    e: { x: 324, y: 20, w: 48, h: 32 },
    f: { x: 20, y: 100, w: 48, h: 32 },
    g: { x: 90, y: 100, w: 48, h: 32 },
    h: { x: 160, y: 100, w: 48, h: 32 },
    i: { x: 238, y: 100, w: 48, h: 32 },
}

// ---- assertion helpers (always name check, wanted, got) ----
function fail(check, wanted, got) {
    throw new Error(`[${check}] wanted ${wanted}, got ${got}`)
}
function check(name, ok, wanted, got) {
    if (!ok) fail(name, wanted, got)
}
function checkEq(name, got, want) {
    if (got !== want) fail(name, JSON.stringify(want), JSON.stringify(got))
}
function isCloseRgb(got, want, tol = TOL) {
    return [0, 1, 2].every((i) => Math.abs(got[i] - want[i]) <= tol)
}
function checkRgb(name, got, want, tol = TOL) {
    if (!isCloseRgb(got, want, tol)) {
        fail(name, `rgb(${want.join(", ")}) ±${tol}`, `rgb(${got.join(", ")})`)
    }
}
function checkNotRgb(name, got, forbidden, tol = 25) {
    if (isCloseRgb(got, forbidden, tol)) {
        fail(name, `not rgb(${forbidden.join(", ")})`, `rgb(${got.join(", ")})`)
    }
}
function extractBlobUrl(cssValue) {
    const m = cssValue.match(/url\(["']?(blob:[^"')]+)["']?\)/)
    return m ? m[1] : null
}
function checkSlice(name, got, expectedNum, fill) {
    const want = fill ? [`${expectedNum} fill`, `${expectedNum} ${expectedNum} ${expectedNum} ${expectedNum} fill`]
        : [`${expectedNum}`, `${expectedNum} ${expectedNum} ${expectedNum} ${expectedNum}`]
    check(name, want.includes(got), want.join(" or "), JSON.stringify(got))
}
function checkWidth4(name, got, expectedPx) {
    const p = `${expectedPx}px`
    const want = [p, `${p} ${p} ${p} ${p}`]
    check(name, want.includes(got), want.join(" or "), JSON.stringify(got))
}
function countTransitions(samples, channel = 0, threshold = 100) {
    let n = 0
    for (let i = 1; i < samples.length; i++) {
        if (Math.abs(samples[i][channel] - samples[i - 1][channel]) > threshold) n++
    }
    return n
}

// ---- DOM & screenshot helpers ----
async function inspectPanels(page, keys) {
    return page.evaluate((keys) => {
        const out = {}
        for (const k of keys) {
            const el = document.querySelector(`[data-efui-id="${window.api.id_of(k)}"]`)
            if (!el) throw new Error(`missing DOM element for panel "${k}"`)
            const cs = getComputedStyle(el)
            const r = el.getBoundingClientRect()
            out[k] = {
                rect: { x: r.x, y: r.y, width: r.width, height: r.height },
                borderImageSource: cs.borderImageSource,
                borderImageSlice: cs.borderImageSlice,
                borderImageWidth: cs.borderImageWidth,
                borderImageRepeat: cs.borderImageRepeat,
                imageRendering: cs.imageRendering,
                borderTopWidth: cs.borderTopWidth,
                borderStyle: cs.borderTopStyle,
                backgroundColor: cs.backgroundColor,
                outlineStyle: cs.outlineStyle,
                outlineWidth: cs.outlineWidth,
                outlineOffset: cs.outlineOffset,
                outlineColor: cs.outlineColor,
            }
        }
        return out
    }, keys)
}

async function waitRaf(page, count = 2) {
    await page.evaluate((n) => new Promise((resolve) => {
        const tick = (left) => left <= 0 ? resolve() : requestAnimationFrame(() => tick(left - 1))
        tick(n)
    }), count)
}

/** Captures a device-pixel screenshot and decodes it to an RGBA reader via OffscreenCanvas. */
async function captureShot(page, dpr) {
    const buf = await page.screenshot({ scale: "device", animations: "disabled" })
    const b64 = buf.toString("base64")
    const meta = await page.evaluate(async (png) => {
        const img = await createImageBitmap(await (await fetch("data:image/png;base64," + png)).blob())
        const canvas = new OffscreenCanvas(img.width, img.height)
        const ctx = canvas.getContext("2d")
        ctx.drawImage(img, 0, 0)
        const data = ctx.getImageData(0, 0, img.width, img.height).data
        return { width: img.width, height: img.height, pixels: Array.from(data) }
    }, b64)
    checkEq("screenshot width", meta.width, VIEWPORT.width * dpr)
    checkEq("screenshot height", meta.height, VIEWPORT.height * dpr)
    const px = (cssX, cssY) => {
        const x = Math.floor(cssX * dpr)
        const y = Math.floor(cssY * dpr)
        const i = (y * meta.width + x) * 4
        return [meta.pixels[i], meta.pixels[i + 1], meta.pixels[i + 2]]
    }
    return { buf, px }
}

/** Retries capturing and running `validator(px)` while newly assigned blob images decode. */
async function waitForPixels(page, dpr, validator) {
    let lastErr
    let lastShot
    for (let attempt = 0; attempt < 25; attempt++) {
        if (attempt > 0) await page.waitForTimeout(80)
        else await waitRaf(page, 2)
        lastShot = await captureShot(page, dpr)
        try {
            validator(lastShot.px)
            return lastShot
        } catch (e) {
            lastErr = e
        }
    }
    return { buf: lastShot.buf, px: lastShot.px, err: lastErr }
}

function saveShot(name, buf) {
    writeFileSync(join(shots, name), buf)
}

function checkCorners(prefix, px, p, corners, center, inset = 4) {
    // Sample inside each corner and immediately past the corner edge in both axes to confirm
    // none of the four corners stretched beyond `inset` CSS pixels.
    checkRgb(`${prefix} TL`, px(p.x + 1, p.y + 1), corners[0])
    checkNotRgb(`${prefix} past TL right`, px(p.x + inset + 1, p.y + 1), corners[0])
    checkNotRgb(`${prefix} past TL down`, px(p.x + 1, p.y + inset + 1), corners[0])

    checkRgb(`${prefix} TR`, px(p.x + p.w - 2, p.y + 1), corners[1])
    checkNotRgb(`${prefix} past TR left`, px(p.x + p.w - inset - 2, p.y + 1), corners[1])
    checkNotRgb(`${prefix} past TR down`, px(p.x + p.w - 2, p.y + inset + 1), corners[1])

    checkRgb(`${prefix} BL`, px(p.x + 1, p.y + p.h - 2), corners[2])
    checkNotRgb(`${prefix} past BL right`, px(p.x + inset + 1, p.y + p.h - 2), corners[2])
    checkNotRgb(`${prefix} past BL up`, px(p.x + 1, p.y + p.h - inset - 2), corners[2])

    checkRgb(`${prefix} BR`, px(p.x + p.w - 2, p.y + p.h - 2), corners[3])
    checkNotRgb(`${prefix} past BR left`, px(p.x + p.w - inset - 2, p.y + p.h - 2), corners[3])
    checkNotRgb(`${prefix} past BR up`, px(p.x + p.w - 2, p.y + p.h - inset - 2), corners[3])

    checkRgb(`${prefix} centre`, px(p.x + p.w / 2, p.y + p.h / 2), center)
}

function checkInitialPixels(px) {
    // (a) stretched with centre: 4x4 corners, 40px top edge => 4 stretched texels of 10px each.
    checkCorners("initial (a)", px, PANELS.a, [TL, TR, BL, BR], CENTER, 4)
    const aTop = []
    for (let k = 0; k < 40; k++) aTop.push(px(PANELS.a.x + 4 + k, PANELS.a.y + 1))
    checkRgb("initial (a) top edge[0]", aTop[1], T_EVEN)
    checkRgb("initial (a) top edge[1]", aTop[14], T_ODD)
    checkRgb("initial (a) top edge[2]", aTop[24], T_EVEN)
    checkRgb("initial (a) top edge[3]", aTop[34], T_ODD)
    const aTopTrans = countTransitions(aTop, 0, 100)
    checkEq("initial (a) top edge stretch transitions", aTopTrans, 3)

    const aLeft = []
    for (let k = 0; k < 24; k++) aLeft.push(px(PANELS.a.x + 1, PANELS.a.y + 4 + k))
    checkRgb("initial (a) left edge[0]", aLeft[1], L_EVEN)
    checkRgb("initial (a) left edge[3]", aLeft[22], L_ODD)
    checkEq("initial (a) left edge stretch transitions", countTransitions(aLeft, 0, 100), 3)

    checkRgb("initial (a) right edge[0]", px(PANELS.a.x + PANELS.a.w - 2, PANELS.a.y + 5), R_EVEN)
    checkRgb("initial (a) right edge[3]", px(PANELS.a.x + PANELS.a.w - 2, PANELS.a.y + PANELS.a.h - 6), R_ODD)
    checkRgb("initial (a) bottom edge[0]", px(PANELS.a.x + 5, PANELS.a.y + PANELS.a.h - 2), B_EVEN)
    checkRgb("initial (a) bottom edge[3]", px(PANELS.a.x + PANELS.a.w - 6, PANELS.a.y + PANELS.a.h - 2), B_ODD)

    // (b) repeat with centre: inner 40x24 = 10x6 whole 4x4 tiles, alternating every CSS px.
    checkCorners("initial (b)", px, PANELS.b, [TL, TR, BL, BR], CENTER, 4)
    const bTop = []
    for (let k = 0; k < 40; k++) bTop.push(px(PANELS.b.x + 4 + k, PANELS.b.y + 1))
    const bTopTrans = countTransitions(bTop, 0, 100)
    checkEq("initial (b) top edge repeat transitions", bTopTrans, 39)
    for (let k = 0; k < 40; k++) {
        checkRgb(`initial (b) top tile pixel ${k}`, bTop[k], k % 2 === 0 ? T_EVEN : T_ODD)
    }
    const bLeft = []
    for (let k = 0; k < 24; k++) bLeft.push(px(PANELS.b.x + 1, PANELS.b.y + 4 + k))
    const bLeftTrans = countTransitions(bLeft, 0, 100)
    checkEq("initial (b) left edge repeat transitions", bLeftTrans, 23)
    for (let k = 0; k < 24; k++) {
        checkRgb(`initial (b) left tile pixel ${k}`, bLeft[k], k % 2 === 0 ? L_EVEN : L_ODD)
    }
    checkRgb("initial (b) right edge tile 0", px(PANELS.b.x + PANELS.b.w - 2, PANELS.b.y + 4), R_EVEN)
    checkRgb("initial (b) right edge tile 1", px(PANELS.b.x + PANELS.b.w - 2, PANELS.b.y + 5), R_ODD)
    checkRgb("initial (b) bottom edge tile 0", px(PANELS.b.x + 4, PANELS.b.y + PANELS.b.h - 2), B_EVEN)
    checkRgb("initial (b) bottom edge tile 1", px(PANELS.b.x + 5, PANELS.b.y + PANELS.b.h - 2), B_ODD)

    // (c) hollow centre over mint layer (own magenta bg is hidden while loaded).
    checkCorners("initial (c)", px, PANELS.c, [TL, TR, BL, BR], MINT_BG, 4)

    // (d) scale 2: corners are 8x8 CSS px, inner 48x32 = 6x4 whole 8x8 tiles.
    checkCorners("initial (d)", px, PANELS.d, [TL, TR, BL, BR], CENTER, 8)
    checkRgb("initial (d) TL at (6,2)", px(PANELS.d.x + 6, PANELS.d.y + 2), TL)
    checkRgb("initial (d) TL at (2,6)", px(PANELS.d.x + 2, PANELS.d.y + 6), TL)
    checkRgb("initial (d) top edge at (9,2)", px(PANELS.d.x + 9, PANELS.d.y + 2), T_EVEN)
    checkRgb("initial (d) left edge at (2,9)", px(PANELS.d.x + 2, PANELS.d.y + 9), L_EVEN)
    checkRgb("initial (d) TR at (w-7,6)", px(PANELS.d.x + PANELS.d.w - 7, PANELS.d.y + 6), TR)
    checkRgb("initial (d) BL at (6,h-7)", px(PANELS.d.x + 6, PANELS.d.y + PANELS.d.h - 7), BL)
    checkRgb("initial (d) BR at (w-7,h-7)", px(PANELS.d.x + PANELS.d.w - 7, PANELS.d.y + PANELS.d.h - 7), BR)

    // (e) 2px white border drawn over the 9-slice via inset outline.
    checkRgb("initial (e) border TL", px(PANELS.e.x + 1, PANELS.e.y + 1), WHITE)
    checkRgb("initial (e) border TR", px(PANELS.e.x + PANELS.e.w - 2, PANELS.e.y + 1), WHITE)
    checkRgb("initial (e) border BL", px(PANELS.e.x + 1, PANELS.e.y + PANELS.e.h - 2), WHITE)
    checkRgb("initial (e) border BR", px(PANELS.e.x + PANELS.e.w - 2, PANELS.e.y + PANELS.e.h - 2), WHITE)
    checkRgb("initial (e) corner inside border TL", px(PANELS.e.x + 3, PANELS.e.y + 3), TL)
    checkRgb("initial (e) corner inside border TR", px(PANELS.e.x + PANELS.e.w - 4, PANELS.e.y + 3), TR)
    checkRgb("initial (e) corner inside border BL", px(PANELS.e.x + 3, PANELS.e.y + PANELS.e.h - 4), BL)
    checkRgb("initial (e) corner inside border BR", px(PANELS.e.x + PANELS.e.w - 4, PANELS.e.y + PANELS.e.h - 4), BR)
    checkRgb("initial (e) centre", px(PANELS.e.x + PANELS.e.w / 2, PANELS.e.y + PANELS.e.h / 2), CENTER)

    // (f) unhovered button shows plain normal background.
    checkRgb("initial (f) unhovered corner", px(PANELS.f.x + 1, PANELS.f.y + 1), F_BG)
    checkRgb("initial (f) unhovered centre", px(PANELS.f.x + PANELS.f.w / 2, PANELS.f.y + PANELS.f.h / 2), F_BG)

    // (g) late texture not loaded yet shows plain background.
    checkRgb("initial (g) unloaded corner", px(PANELS.g.x + 1, PANELS.g.y + 1), G_BG)
    checkRgb("initial (g) unloaded centre", px(PANELS.g.x + PANELS.g.w / 2, PANELS.g.y + PANELS.g.h / 2), G_BG)

    // (h) initially loaded shows primary 9-slice.
    checkCorners("initial (h)", px, PANELS.h, [TL, TR, BL, BR], CENTER, 4)

    // (i) plain comparison box.
    checkRgb("initial (i) corner", px(PANELS.i.x + 1, PANELS.i.y + 1), I_BG)
    checkRgb("initial (i) centre", px(PANELS.i.x + PANELS.i.w / 2, PANELS.i.y + PANELS.i.h / 2), I_BG)
}

function checkHoverPixels(px) {
    checkCorners("hover (f)", px, PANELS.f, [TL_H, TR_H, BL_H, BR_H], CENTER_H, 4)
}

function checkAfterPixels(px) {
    // (a) updated to replacement texture.
    checkCorners("after (a) replaced", px, PANELS.a, [TL2, TR2, BL2, BR2], CENTER2, 4)
    // (b)-(e) remain on primary texture (replacing (a) and removing (h) left tex_main alone).
    checkCorners("after (b) unchanged", px, PANELS.b, [TL, TR, BL, BR], CENTER, 4)
    checkCorners("after (c) unchanged", px, PANELS.c, [TL, TR, BL, BR], MINT_BG, 4)
    checkRgb("after (d) unchanged TL", px(PANELS.d.x + 6, PANELS.d.y + 2), TL)
    checkRgb("after (e) unchanged corner", px(PANELS.e.x + 3, PANELS.e.y + 3), TL)
    // (g) late texture loaded.
    checkCorners("after (g) late loaded", px, PANELS.g, [TL_L, TR_L, BL_L, BR_L], CENTER_L, 4)
    // (h) texture removed -> falls back to rose background.
    checkRgb("after (h) removed corner", px(PANELS.h.x + 1, PANELS.h.y + 1), H_BG)
    checkRgb("after (h) removed centre", px(PANELS.h.x + PANELS.h.w / 2, PANELS.h.y + PANELS.h.h / 2), H_BG)
}

function checkBoxEq(name, got, want) {
    checkEq(`${name} width`, got.width, want.width)
    checkEq(`${name} height`, got.height, want.height)
}

function checkPanelPos(name, got, want) {
    checkEq(`${name} x`, got.x, want.x)
    checkEq(`${name} y`, got.y, want.y)
    checkEq(`${name} width`, got.w ?? got.width, want.w)
    checkEq(`${name} height`, got.h ?? got.height, want.h)
}

async function runCase(browser, browserName, dpr) {
    const context = await browser.newContext({ viewport: VIEWPORT, deviceScaleFactor: dpr })
    const page = await context.newPage()
    const log = []
    page.on("console", (m) => log.push(`${m.type()}: ${m.text()}`))
    page.on("pageerror", (e) => log.push(`pageerror: ${e.message}`))
    try {
        await page.goto(url)
        await page.waitForFunction(() => window.api && window.__blobStats, { timeout: 20_000 })

        // ---- 1. Initial blob URL counts (4 textures loaded: a, main, hover, h; late absent) ----
        const initBlobs = await page.evaluate(() => window.__blobStats())
        checkEq("initial blob created count", initBlobs.created, 4)
        checkEq("initial blob revoked count", initBlobs.revoked, 0)
        checkEq("initial blob live count", initBlobs.live, 4)

        // ---- 2. Computed border-image-* / outline / background-color and bounding boxes ----
        const keys = Object.keys(PANELS)
        const s = await inspectPanels(page, keys)
        for (const k of keys) checkPanelPos(`rect (${k})`, s[k].rect, PANELS[k])
        for (const k of ["a", "b", "c", "e", "f", "g", "h"]) {
            checkBoxEq(`box (${k}) vs (i)`, s[k].rect, s.i.rect)
        }

        const urlABefore = extractBlobUrl(s.a.borderImageSource)
        const urlHBefore = extractBlobUrl(s.h.borderImageSource)
        check("computed (a) border-image-source is blob URL", Boolean(urlABefore), "url(\"blob:...\")", JSON.stringify(s.a.borderImageSource))
        checkSlice("computed (a) border-image-slice", s.a.borderImageSlice, 4, true)
        checkWidth4("computed (a) border-image-width", s.a.borderImageWidth, 4)
        checkEq("computed (a) border-image-repeat", s.a.borderImageRepeat, "stretch")
        checkEq("computed (a) image-rendering", s.a.imageRendering, "pixelated")
        checkEq("computed (a) border-top-width", s.a.borderTopWidth, "0px")
        checkEq("computed (a) background-color hidden", s.a.backgroundColor, "rgba(0, 0, 0, 0)")

        checkSlice("computed (b) border-image-slice", s.b.borderImageSlice, 4, true)
        checkWidth4("computed (b) border-image-width", s.b.borderImageWidth, 4)
        checkEq("computed (b) border-image-repeat", s.b.borderImageRepeat, "repeat")
        checkEq("computed (b) image-rendering", s.b.imageRendering, "pixelated")

        checkSlice("computed (c) border-image-slice (hollow)", s.c.borderImageSlice, 4, false)
        checkWidth4("computed (c) border-image-width", s.c.borderImageWidth, 4)
        checkEq("computed (c) background-color hidden", s.c.backgroundColor, "rgba(0, 0, 0, 0)")

        checkSlice("computed (d) border-image-slice", s.d.borderImageSlice, 4, true)
        checkWidth4("computed (d) border-image-width (scale 2)", s.d.borderImageWidth, 8)

        checkSlice("computed (e) border-image-slice", s.e.borderImageSlice, 4, true)
        checkWidth4("computed (e) border-image-width", s.e.borderImageWidth, 4)
        checkEq("computed (e) border-top-width", s.e.borderTopWidth, "2px")
        checkEq("computed (e) outline-style", s.e.outlineStyle, "solid")
        checkEq("computed (e) outline-width", s.e.outlineWidth, "2px")
        checkEq("computed (e) outline-offset", s.e.outlineOffset, "-2px")
        checkEq("computed (e) outline-color", s.e.outlineColor, "rgb(255, 255, 255)")

        checkEq("computed (f) unhovered border-image-source", s.f.borderImageSource, "none")
        checkEq("computed (f) unhovered border-top-width", s.f.borderTopWidth, "0px")
        checkEq("computed (f) unhovered background-color", s.f.backgroundColor, "rgb(60, 60, 75)")

        checkEq("computed (g) unloaded border-image-source", s.g.borderImageSource, "none")
        checkEq("computed (g) unloaded background-color", s.g.backgroundColor, "rgb(100, 100, 120)")

        check("computed (h) loaded border-image-source is blob URL", Boolean(urlHBefore), "url(\"blob:...\")", JSON.stringify(s.h.borderImageSource))
        checkEq("computed (h) loaded background-color hidden", s.h.backgroundColor, "rgba(0, 0, 0, 0)")

        checkEq("computed (i) border-image-source", s.i.borderImageSource, "none")
        checkEq("computed (i) background-color", s.i.backgroundColor, "rgb(70, 70, 85)")

        // ---- 3. Initial screenshot pixels ----
        const initShot = await waitForPixels(page, dpr, checkInitialPixels)
        saveShot(`${browserName}-dpr${dpr}-initial.png`, initShot.buf)
        if (initShot.err) throw initShot.err

        // ---- 4. 60 idle frames without a change create/revoke no blob URLs ----
        const beforeIdle = await page.evaluate(() => window.__blobStats())
        await page.evaluate(() => new Promise((resolve) => {
            let left = 60
            const frame = () => {
                window.api.step(1)
                if (--left <= 0) resolve()
                else requestAnimationFrame(frame)
            }
            requestAnimationFrame(frame)
        }))
        const afterIdle = await page.evaluate(() => window.__blobStats())
        checkEq("60 idle frames blob created count", afterIdle.created, beforeIdle.created)
        checkEq("60 idle frames blob revoked count", afterIdle.revoked, beforeIdle.revoked)
        checkEq("60 idle frames total blob created count", afterIdle.allCreated, beforeIdle.allCreated)
        checkEq("60 idle frames total blob revoked count", afterIdle.allRevoked, beforeIdle.allRevoked)

        // ---- 5. Hover button (f): look changes, box stays equal to (i) ----
        await page.mouse.move(PANELS.f.x + PANELS.f.w / 2, PANELS.f.y + PANELS.f.h / 2)
        await page.waitForFunction((id) => {
            const el = document.querySelector(`[data-efui-id="${id}"]`)
            return el && getComputedStyle(el).borderImageSource.startsWith("url(")
        }, await page.evaluate(() => window.api.id_of("f")), { timeout: 5_000 })
        const hovered = await inspectPanels(page, ["f", "i"])
        checkBoxEq("hovered (f) box vs (i)", hovered.f.rect, hovered.i.rect)
        checkEq("hovered (f) border-top-width", hovered.f.borderTopWidth, "0px")
        check("hovered (f) border-image-source is blob URL", Boolean(extractBlobUrl(hovered.f.borderImageSource)),
            "url(\"blob:...\")", JSON.stringify(hovered.f.borderImageSource))
        const hoverShot = await waitForPixels(page, dpr, checkHoverPixels)
        saveShot(`${browserName}-dpr${dpr}-hover.png`, hoverShot.buf)
        if (hoverShot.err) throw hoverShot.err
        await page.mouse.move(5, 5)
        await waitRaf(page, 2)

        // ---- 6. Replace (a), load (g), remove (h) — checking blob URL lifecycle step by step ----
        const preReplace = await page.evaluate(() => window.__blobStats())
        await page.evaluate(() => window.api.replace_a())
        const postReplace = await page.evaluate(() => window.__blobStats())
        const sReplace = await inspectPanels(page, ["a"])
        const urlAAfter = extractBlobUrl(sReplace.a.borderImageSource)
        checkEq("replace (a) blob created delta", postReplace.created - preReplace.created, 1)
        checkEq("replace (a) blob revoked delta", postReplace.revoked - preReplace.revoked, 1)
        check("replace (a) revoked old URL", postReplace.revokedUrls.includes(urlABefore), urlABefore, JSON.stringify(postReplace.revokedUrls))
        check("replace (a) assigned a new blob URL", Boolean(urlAAfter) && urlAAfter !== urlABefore,
            `blob URL != ${urlABefore}`, JSON.stringify(sReplace.a.borderImageSource))
        check("replace (a) new URL is still live", !postReplace.revokedUrls.includes(urlAAfter),
            "not revoked", JSON.stringify(urlAAfter))

        const preLoadG = postReplace
        await page.evaluate(() => window.api.load_g())
        const postLoadG = await page.evaluate(() => window.__blobStats())
        const sLoadG = await inspectPanels(page, ["g"])
        checkEq("load (g) blob created delta", postLoadG.created - preLoadG.created, 1)
        checkEq("load (g) blob revoked delta", postLoadG.revoked - preLoadG.revoked, 0)
        check("load (g) border-image-source is blob URL", Boolean(extractBlobUrl(sLoadG.g.borderImageSource)),
            "url(\"blob:...\")", JSON.stringify(sLoadG.g.borderImageSource))
        checkEq("load (g) background-color hidden", sLoadG.g.backgroundColor, "rgba(0, 0, 0, 0)")

        const preRemoveH = postLoadG
        await page.evaluate(() => window.api.remove_h())
        const postRemoveH = await page.evaluate(() => window.__blobStats())
        const sRemoveH = await inspectPanels(page, ["h"])
        checkEq("remove (h) blob created delta", postRemoveH.created - preRemoveH.created, 0)
        checkEq("remove (h) blob revoked delta", postRemoveH.revoked - preRemoveH.revoked, 1)
        check("remove (h) revoked old URL", postRemoveH.revokedUrls.includes(urlHBefore), urlHBefore, JSON.stringify(postRemoveH.revokedUrls))
        checkEq("remove (h) border-image-source", sRemoveH.h.borderImageSource, "none")
        checkEq("remove (h) background-color restored", sRemoveH.h.backgroundColor, "rgb(210, 60, 140)")

        // ---- 7. Screenshot pixels after replace / late load / remove ----
        const afterShot = await waitForPixels(page, dpr, checkAfterPixels)
        saveShot(`${browserName}-dpr${dpr}-after.png`, afterShot.buf)
        if (afterShot.err) throw afterShot.err

        console.log(`  ok    ${browserName} dpr=${dpr} (blobs: created=${postRemoveH.created} revoked=${postRemoveH.revoked} live=${postRemoveH.live})`)
        return true
    } catch (e) {
        console.log(`  FAIL  ${browserName} dpr=${dpr}: ${e.message}`)
        if (log.length) {
            console.log(log.slice(-25).map((l) => `        ${l}`).join("\n"))
        } else {
            console.log("        (no console output)")
        }
        return false
    } finally {
        await context.close()
    }
}

const wanted = process.argv.slice(2)
let failures = 0
try {
    for (const name of wanted.length ? wanted : ["chromium", "firefox"]) {
        if (!playwright[name]) {
            console.log(`  FAIL  unknown browser "${name}" (expected chromium or firefox)`)
            failures++
            continue
        }
        for (const dpr of [1, 2]) {
            // Playwright's Firefox loses `deviceScaleFactor` on cross-origin isolated pages (this
            // one needs COOP/COEP), so Firefox gets the scale from its own setting.
            const browser = await playwright[name].launch(
                name === "firefox" ? { firefoxUserPrefs: { "layout.css.devPixelsPerPx": String(dpr) } } : {})
            try {
                console.log(`\n${name} ${browser.version()}`)
                if (!(await runCase(browser, name, dpr))) failures++
            } finally {
                await browser.close()
            }
        }
    }
} finally {
    server.close()
}

console.log(failures ? `\n${failures} failed` : "\nall passed")
process.exit(failures ? 1 : 0)
