// End to end PWA checks of one example's web build (docs/PWA_PLAN.md P5.3), see README.md.
//
//   node run.mjs [example] [--build] [--frontend xtask,web.py] [--dist DIR]
//                [--only core,saves,upgrade,corrupt,fallback,embed] [--browser chromium,firefox] [--headed]
//   --headed shows Firefox in a window (Chromium stays headless); run it under scripts/with_xvfb.sh
import { execFileSync } from "node:child_process"
import { cp, rm, readFile } from "node:fs/promises"
import { existsSync } from "node:fs"
import { join, resolve } from "node:path"
import { parseArgs } from "node:util"
import { core } from "./core.mjs"
import { corrupt } from "./corrupt.mjs"
import { frameBehaviour, frameInput, hostApi, matrix, sandboxLink, standalone } from "./embed.mjs"
import { fallback } from "./fallback.mjs"
import { check, failed, here, out } from "./lib.mjs"
import { saves } from "./saves.mjs"
import { upgrade } from "./upgrade.mjs"

const root = resolve(here, "../..")
const { values: opts, positionals } = parseArgs({
    allowPositionals: true,
    options: {
        build: { type: "boolean" }, dist: { type: "string" }, headed: { type: "boolean" },
        browser: { type: "string", default: "chromium,firefox" },
        frontend: { type: "string", default: "xtask" },
        only: { type: "string", default: "core,saves,upgrade,corrupt,fallback,embed" },
    },
})
const example = positionals[0] || "ruin_blade"
const only = opts.only.split(",")

// What the example's project file has to produce, and whether it keeps the sound setting.
const BRANDING = {
    ruin_blade: { name: "Ruin Blade", shortName: "Ruin Blade", themeColor: "#1b1430", orientation: "landscape" },
}
const SAVING = ["ruin_blade"]

const BUILD = {
    xtask: ["cargo", ["xtask", "build", example, "web", "--release"]],
    "web.py": ["python3", ["scripts/web.py", "build", example, "--release"]],
}

/** The directory to test for one frontend: built now, or an existing build. */
async function distOf(frontend) {
    let dist = resolve(opts.dist || join(root, "dist", example))
    if (opts.build) {
        execFileSync(...BUILD[frontend], { cwd: root, stdio: "inherit" })
        const copy = join(out, `dist-${frontend}`)
        await rm(copy, { recursive: true, force: true })
        await cp(dist, copy, { recursive: true })
        dist = copy
    }
    if (!existsSync(join(dist, "asset-manifest.json"))) throw new Error(`${dist} is not a web build (use --build)`)
    return dist
}

const frontends = opts.frontend.split(",")
if (frontends.length > 1 && !opts.build) throw new Error("several frontends need --build")
const dists = []
for (const frontend of frontends) dists.push([frontend, await distOf(frontend)])

// The frame input and host API checks watch what examples/input_test logs.
let inputDist = join(root, "dist/input_test")
if (only.includes("embed")) {
    if (opts.build) execFileSync("cargo", ["xtask", "build", "input_test", "web", "--release"], { cwd: root, stdio: "inherit" })
    if (!existsSync(join(inputDist, "asset-manifest.json"))) throw new Error(`${inputDist} is missing (use --build)`)
}

if (dists.length > 1) {
    console.log("\nfrontends")
    for (const file of ["index.html", "manifest.webmanifest", "sw.js", "main.js", "boot.js", "isolation.js",
        "pwa.js", "variant.js", "embed.js", "host.js",
        "coi-serviceworker.min.js", "icons/icon-192.png",
        "icons/icon-512.png", "icons/icon-maskable-512.png", "icons/apple-touch-icon.png"]) {
        // The build hash differs with the wasm; everything else is the same file.
        const read = async (dist) => (await readFile(join(dist, file), "latin1")).replace(/(BUILD_HASH = )"\w+"/, "$1")
        check(`both frontends write the same ${file}`, await read(dists[0][1]) === await read(dists[1][1]))
    }
    const mods = async (dist) => {
        const manifest = JSON.parse(await readFile(join(dist, "asset-manifest.json"), "utf8"))
        return JSON.stringify(Object.entries(manifest.files).filter(([path]) => path.startsWith("mods/")).sort())
    }
    const packed = await mods(dists[0][1])
    check("both frontends pack the same mods", packed === await mods(dists[1][1]), packed)
}

// --headed is for Firefox, which has no headless WebGL on some Linux hosts. Chromium stays headless:
// in a window its driver sends synthetic touches to a cross-site frame at the wrong position.
for (const name of opts.browser.split(",")) {
    const headed = !!opts.headed && name === "firefox"
    for (const [frontend, dist] of dists) {
        const run = { name, dist, headed, label: `${example}-${frontend}` }
        console.log(`\n==== ${name}, ${example}, built by ${frontend}`)
        if (only.includes("core")) await core(run, BRANDING[example])
        // The other scenarios test the page and worker, which every frontend ships unchanged.
        if (frontend !== frontends[0] || !SAVING.includes(example)) continue
        if (only.includes("saves")) await saves(run)
        if (only.includes("upgrade")) await upgrade(run)
        if (only.includes("corrupt")) await corrupt(run)
        if (only.includes("fallback")) await fallback(run)
        if (only.includes("embed")) {
            const input = { name, dist: inputDist, headed, label: `input_test-${frontend}` }
            await matrix(run)
            await frameBehaviour(run)
            await sandboxLink(run)
            await frameInput(input)
            await hostApi(input)
            await hostApi(run) // again with a game that has sound, for mute
            await standalone(run)
        }
    }
}
console.log(failed ? `\n${failed} check(s) failed` : "\nall checks passed")
process.exit(failed ? 1 : 0)
