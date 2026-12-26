// Changes a copy of a web build the way a new deployment would: new content, new asset-manifest.json
// and the new build hash in sw.js (the same rules as xtask/src/pwa.rs).
import { createHash } from "node:crypto"
import { mkdir, readFile, readdir, rm, writeFile } from "node:fs/promises"
import { dirname, join, relative, sep } from "node:path"

const EXCLUDED = ["sw.js", "coi-serviceworker.min.js", "asset-manifest.json", "_headers"]
const sha = (data) => createHash("sha256").update(data).digest("hex")

export const readManifest = async (site) => JSON.parse(await readFile(join(site, "asset-manifest.json"), "utf8"))

/** The wasm packages of the build in `site` ("mt", "st"). */
export const builtVariants = async (site) => Object.keys((await readManifest(site)).variants ?? { mt: true })

/** Leaves only the threaded package, as `--threads-only` builds. */
export async function threadsOnly(site) {
    await rm(join(site, "pkg/st"), { recursive: true, force: true })
    await deploy(site, {})
}

export async function deploy(site, changes) {
    const old = (await readManifest(site)).build_hash
    for (const [path, content] of Object.entries(changes)) {
        await mkdir(dirname(join(site, path)), { recursive: true })
        await writeFile(join(site, path), content)
    }
    const entries = [], sizes = new Map()
    for (const e of await readdir(site, { recursive: true, withFileTypes: true })) {
        const path = relative(site, join(e.parentPath, e.name)).split(sep).join("/")
        if (!e.isFile() || EXCLUDED.includes(path)) continue
        const data = await readFile(join(site, path))
        entries.push([path, sha(data)])
        sizes.set(path, data.length)
    }
    entries.sort(([a], [b]) => Buffer.compare(Buffer.from(a), Buffer.from(b)))
    const build = sha(entries.map(([p, h]) => `${p}\0${h}\n`).join(""))
    // The files of each wasm package, as the builds list them; none for the earlier flat pkg/.
    const lists = ["mt", "st"]
        .map((v) => [v, entries.map(([p]) => p).filter((p) => p.startsWith(`pkg/${v}/`))])
        .filter(([, paths]) => paths.length)
    const variants = lists.length ? Object.fromEntries(lists) : undefined
    await writeFile(join(site, "asset-manifest.json"),
        JSON.stringify({ build_hash: build, files: Object.fromEntries(entries),
            sizes: Object.fromEntries(entries.map(([p]) => [p, sizes.get(p)])), variants }, null, 2) + "\n")
    const sw = join(site, "sw.js")
    await writeFile(sw, (await readFile(sw, "utf8")).replace(old, build))
    return build
}
