// templates/web/boot.js without a browser: `node --test`.
import { test } from "node:test"
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { readFile } from "node:fs/promises"

const source = await readFile(new URL("../../templates/web/boot.js", import.meta.url))
const { bootContext, bootPaths, loadManifest, preload } = await import("data:text/javascript;base64," + source.toString("base64"))

const site = (files) => {
    const manifest = { build_hash: "b", files: {} }
    for (const [p, body] of Object.entries(files)) manifest.files[p] = createHash("sha256").update(body).digest("hex")
    let running = 0, peak = 0
    const asked = []
    const fetchFn = async (url) => {
        const path = decodeURIComponent(url.slice(2))
        asked.push(url)
        peak = Math.max(peak, ++running)
        await new Promise((ok) => setTimeout(ok, 2))
        running--
        return path in files ? new Response(files[path]) : new Response("", { status: 404 })
    }
    return { manifest, fetchFn, asked, peak: () => peak }
}

test("only startup content is loaded", () => {
    const files = { "assets/a.png": 1, "scenes/a.ron": 1, "prefabs/P.ron": 1, "scripts/s.efvm": 1, "scripts/s.efa": 1,
        "mods/m.efmod": 1, "mods/readme.txt": 1, "pkg/g_bg.wasm": 1 }
    assert.deepEqual(bootPaths(files), ["mods/m.efmod", "prefabs/P.ron", "scenes/a.ron", "scripts/s.efvm"])
})

test("bounded concurrency, progress, contents and encoded URLs", async () => {
    const files = Object.fromEntries(Array.from({ length: 9 }, (_, i) => [`scenes/level ${i}#.ron`, "scene " + i]))
    const s = site(files)
    const seen = []
    const out = await preload(s.manifest, { fetchFn: s.fetchFn, concurrency: 3, onProgress: (d, t) => seen.push(`${d}/${t}`) })
    assert.equal(out.size, 9)
    assert.equal(new TextDecoder().decode(out.get("scenes/level 4#.ron")), "scene 4")
    assert.equal(s.peak(), 3)
    assert.equal(seen.at(-1), "9/9")
    assert.ok(s.asked.includes("./scenes/level%200%23.ron"))
})

test("budget, missing file and wrong content fail", async () => {
    const s = site({ "scenes/a.ron": "x".repeat(60), "scenes/b.ron": "y".repeat(60) })
    await assert.rejects(preload(s.manifest, { fetchFn: s.fetchFn, budget: 100 }), /boot budget/)
    await preload(s.manifest, { fetchFn: s.fetchFn, budget: 120 })
    s.manifest.files["scenes/c.ron"] = "00"
    await assert.rejects(preload(s.manifest, { fetchFn: s.fetchFn }), /scenes\/c\.ron: 404/)
    delete s.manifest.files["scenes/c.ron"]
    s.manifest.files["scenes/a.ron"] = "00"
    await assert.rejects(preload(s.manifest, { fetchFn: s.fetchFn }), /does not match/)
})

test("no manifest is no content; the context hands the files over once", async () => {
    assert.equal(await loadManifest(async () => new Response("", { status: 404 })), null)
    await assert.rejects(loadManifest(async () => new Response("", { status: 500 })), /500/)
    const files = await preload(null)
    const ctx = bootContext(null, files, false)
    assert.equal(ctx.build, null)
    assert.equal(ctx.take(), files)
    assert.equal(ctx.take(), null)
})
