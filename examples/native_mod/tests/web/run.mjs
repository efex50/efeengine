// Portable fallback in real browsers: builds fastmath's native library and wasm fallback from one
// Rust source, packs fastmath.efmod (format 3), builds native_mod for wasm32, serves the page, and
// asserts that the browser runs the EFVM fallback and prints the exact same result as native.
//
//   (cd xtask/pwa-e2e && npm ci) && node examples/native_mod/tests/web/run.mjs [chromium firefox ...]
//
// SKIP_BUILD=1 reuses target/native_mod_web.
import { execFileSync } from "node:child_process"
import { cp, mkdir, readFile, rm, writeFile } from "node:fs/promises"
import { createRequire } from "node:module"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { serve } from "../../../../xtask/pwa-e2e/server.mjs"

const here = dirname(fileURLToPath(import.meta.url))
const example = join(here, "../..")
const root = join(example, "../..")
const modDir = join(example, "mods/fastmath")
const playwright = createRequire(join(root, "xtask/pwa-e2e/package.json"))("playwright-core")
const target = process.env.CARGO_TARGET_DIR ?? join(root, "target")
const site = join(target, "native_mod_web")
const stage = join(target, "native_mod_web_stage")

function hostLib() {
    if (process.platform === "win32") return { triple: "x86_64-pc-windows-msvc", file: "fastmath.dll" }
    if (process.platform === "darwin") {
        const arch = process.arch === "arm64" ? "aarch64" : "x86_64"
        return { triple: `${arch}-apple-darwin`, file: "libfastmath.dylib" }
    }
    const arch = process.arch === "arm64" ? "aarch64" : "x86_64"
    return { triple: `${arch}-unknown-linux-gnu`, file: "libfastmath.so" }
}

if (!process.env.SKIP_BUILD) {
    const { triple, file } = hostLib()
    // 1. Build the native library and the wasm32 fallback from the same Rust source.
    execFileSync("cargo", ["build", "--offline", "--release", "-j", "2", "--manifest-path", join(modDir, "Cargo.toml")], {
        cwd: root,
        stdio: "inherit",
    })
    execFileSync(
        "cargo",
        ["build", "--offline", "--release", "-j", "2", "--target", "wasm32-unknown-unknown", "--manifest-path", join(modDir, "Cargo.toml")],
        {
            cwd: modDir,
            env: { ...process.env, RUSTFLAGS: "-C panic=abort -C link-arg=--export=efe_scratch" },
            stdio: "inherit",
        },
    )

    // 2. Stage and pack fastmath.efmod with both the native library and the EFVM fallback.
    await rm(stage, { recursive: true, force: true })
    await mkdir(join(stage, "native", triple), { recursive: true })
    await cp(join(modDir, "mod.toml"), join(stage, "mod.toml"))
    await cp(join(modDir, "fastmath.native.toml"), join(stage, "fastmath.native.toml"))
    await cp(join(modDir, "target/release", file), join(stage, "native", triple, file))
    await cp(join(modDir, "target/wasm32-unknown-unknown/release/fastmath.wasm"), join(stage, "fastmath.wasm"))
    execFileSync(
        "cargo",
        [
            "run", "--offline", "-q", "-j", "2", "-p", "efescript", "--bin", "efescript", "--",
            "native-describe", join(stage, "fastmath.native.toml"),
            "--target", triple,
            "--lib", join(stage, "native", triple, file),
            "--embedded", `native/${triple}/${file}`,
            "-o", join(stage, "fastmath.efnative.json"),
        ],
        { cwd: root, stdio: "inherit" },
    )
    await rm(site, { recursive: true, force: true })
    await mkdir(join(site, "pkg"), { recursive: true })
    execFileSync(
        "cargo",
        ["run", "--offline", "-q", "-j", "2", "-p", "efescript", "--bin", "efescript", "--", "pack", stage, "-o", join(site, "fastmath.efmod")],
        { cwd: root, stdio: "inherit" },
    )

    // 3. Build native_mod for wasm32 (without shared-memory flags; headless fallback page needs none).
    execFileSync(
        "cargo",
        ["build", "--offline", "--release", "-j", "2", "--lib", "--target", "wasm32-unknown-unknown", "-p", "native_mod"],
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
    await cp(join(example, "web/index.html"), join(site, "index.html"))
}

// Sanity check that the packaged .efmod exists.
await readFile(join(site, "fastmath.efmod"))

const LAUNCH = {
    chromium: { args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"] },
    firefox: {},
}
let failed = 0
function check(name, ok, detail = "") {
    if (!ok) failed++
    console.log(`  ${ok ? "PASS" : "FAIL"}  ${name}${detail ? `  (${detail})` : ""}`)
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
        await page.getByText("Review mod permissions", { exact: true }).waitFor({ timeout: 60000 })
        check("explains why native is unavailable", await page.getByText(/Browsers cannot run native libraries/).isVisible())
        check("no native approval button", await page.getByRole("button", { name: "Allow native library" }).count() === 0)
        await page.getByRole("button", { name: "Run fallback" }).click()
        await page.waitForFunction(() => {
            const el = document.getElementById("out")
            return el && (el.dataset.status === "pass" || el.dataset.status === "fail")
        }, null, { timeout: 60000 })
        const status = await page.getAttribute("#out", "data-status")
        const text = await page.textContent("#out")
        check("page status is pass", status === "pass", text)
        check("uses approved EFVM fallback (wasm_only)", text.includes("backend: efvm_fallback (wasm_only)"), text)
        check("matches native result", text.includes("fastmath dot=32.0 add=42"), text)
        check("no page errors", errors.length === 0, errors.join("; "))
        await writeFile(join(site, `result-${name}.txt`), text ?? "")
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
