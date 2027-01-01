// Browser acceptance test for mod system sides (A6): builds `native_mod` headless for wasm32
// (`--no-default-features`), serves the committed `mod_sides.efmod` alongside `mod_sides.html`,
// runs 10 frames for Server, Client, and no role, prints the four counters for each role, and
// asserts exact matches (`[10,0,10,10]`, `[0,10,10,10]`, `[10,10,10,10]`).
//
//   (cd xtask/pwa-e2e && npm ci) && node examples/native_mod/tests/web/run_mod_sides.mjs [chromium firefox ...]
//
// Regenerate the committed package with:
//   cargo run --offline -p efescript -- pack examples/native_mod/mods/mod_sides \
//     --api examples/native_mod/mods/mod_sides/test.efapi \
//     -o examples/native_mod/tests/web/mod_sides.efmod
//
// SKIP_BUILD=1 reuses target/mod_sides_web.
import { execFileSync } from "node:child_process"
import { cp, mkdir, readFile, rm, writeFile } from "node:fs/promises"
import { createRequire } from "node:module"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { serve } from "../../../../xtask/pwa-e2e/server.mjs"

const here = dirname(fileURLToPath(import.meta.url))
const example = join(here, "../..")
const root = join(example, "../..")
const playwright = createRequire(join(root, "xtask/pwa-e2e/package.json"))("playwright-core")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const site = join(target, "mod_sides_web")

const EXPECTED = {
    server: [10, 0, 10, 10],
    client: [0, 10, 10, 10],
    none: [10, 10, 10, 10],
}

if (!process.env.SKIP_BUILD) {
    await rm(site, { recursive: true, force: true })
    await mkdir(join(site, "pkg"), { recursive: true })
    execFileSync(
        "cargo",
        [
            "build", "--offline", "--release", "-j", "2", "--lib",
            "--no-default-features", "--target", "wasm32-unknown-unknown", "-p", "native_mod",
        ],
        {
            cwd: root,
            env: { ...process.env, RUSTFLAGS: "" },
            stdio: "inherit",
        },
    )
    const wasmOut = join(target, "wasm32-unknown-unknown/release/native_mod.wasm")
    execFileSync("wasm-bindgen", ["--target", "web", "--out-dir", join(site, "pkg"), "--out-name", "native_mod", wasmOut], {
        cwd: root,
        stdio: "inherit",
    })
    await cp(join(here, "mod_sides.efmod"), join(site, "mod_sides.efmod"))
    await cp(join(here, "mod_sides.html"), join(site, "index.html"))
}

await readFile(join(site, "mod_sides.efmod"))

const LAUNCH = {
    chromium: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"] },
    firefox: {},
}
let failed = 0
function check(name, ok, detail = "") {
    if (!ok) failed++
    console.log(`  ${ok ? "PASS" : "FAIL"}  ${name}${detail ? `  (${detail})` : ""}`)
}
function eq(a, b) {
    return Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((v, i) => v === b[i])
}

async function run(name) {
    console.log(`\n${name}`)
    const server = await serve(site)
    let browser
    try {
        browser = await playwright[name].launch({ headless: true, ...LAUNCH[name] })
        const page = await browser.newPage()
        const errors = []
        page.on("pageerror", (e) => errors.push(String(e)))
        await page.goto(server.url, { waitUntil: "networkidle" })
        await page.waitForFunction(() => {
            const el = document.getElementById("out")
            return el && (el.dataset.status === "pass" || el.dataset.status === "fail")
        }, null, { timeout: 60000 })
        const status = await page.getAttribute("#out", "data-status")
        const raw = (await page.getAttribute("#out", "data-result")) ?? (await page.textContent("#out")) ?? ""
        console.log(`  result: ${raw}`)
        check("page status is pass", status === "pass", raw)
        let parsed = null
        try {
            parsed = JSON.parse(raw)
        } catch (err) {
            check("result is valid JSON", false, String(err))
        }
        if (parsed) {
            for (const role of ["server", "client", "none"]) {
                check(
                    `${role} counters match ${JSON.stringify(EXPECTED[role])}`,
                    eq(parsed[role], EXPECTED[role]),
                    JSON.stringify(parsed[role]),
                )
            }
        }
        check("no page errors", errors.length === 0, errors.join("; "))
        await writeFile(join(site, `result-${name}.txt`), raw)
    } finally {
        try {
            await browser?.close()
        } finally {
            await server.down()
        }
    }
}

const browsers = process.argv.slice(2)
for (const name of browsers.length ? browsers : ["chromium"]) {
    await run(name)
}
if (failed) {
    console.error(`\n${failed} check(s) failed`)
    process.exit(1)
}
