// Importing .efmod packages, for games that take them (efeengine-storage `add_mods`; docs/STORAGE.md,
// "Mods"): an "Add mod" button, drag and drop onto the page, and files opened with the installed
// app (manifest `file_handlers`). All three end in the game's `efeImportMod`.

const MAX_BYTES = 64 * 1024 * 1024 // the engine's hard package limit: do not read larger files

/** `game` is the wasm-bindgen module, after `__engine_start`; `notify(text)` shows a message. */
export function setupMods(game, notify) {
    if (!game.efeModsEnabled?.()) return

    const importFile = async (file) => {
        try {
            if (!file.name.toLowerCase().endsWith(".efmod")) throw "not an .efmod file"
            if (file.size > MAX_BYTES) throw "the file is too large"
            const id = await game.efeImportMod(file.name, new Uint8Array(await file.arrayBuffer()))
            console.info(`mod imported: ${id}`)
            notify(`Mod added: ${id}`)
        } catch (e) {
            const reason = String(e.message ?? e)
            console.warn(`mod not imported: ${file.name}: ${reason}`)
            notify(reason.startsWith(file.name) ? reason : `${file.name}: ${reason}`)
        }
    }
    // One after the other, so that a mod can depend on the one before it in the same batch.
    let queue = Promise.resolve()
    const importAll = (files) => {
        for (const file of files) queue = queue.then(() => importFile(file))
    }

    const input = document.createElement("input")
    Object.assign(input, { type: "file", accept: ".efmod", multiple: true, hidden: true, id: "efe-mod-file" })
    input.addEventListener("change", () => {
        importAll([...input.files])
        input.value = "" // the same file can be chosen again
    })
    const button = document.createElement("button")
    Object.assign(button, { type: "button", id: "efe-mod-add", textContent: "Add mod", title: "Import an .efmod package" })
    button.style.cssText = "position:fixed;left:calc(10px + env(safe-area-inset-left));top:10px;height:36px;" +
        "padding:0 12px;border:0;border-radius:6px;cursor:pointer;background:rgba(0,0,0,.45);color:#fff;" +
        "font:14px system-ui,sans-serif;opacity:.55;z-index:10"
    button.addEventListener("click", () => input.click())
    document.body.append(button, input)

    const hasFiles = (e) => e.dataTransfer?.types.includes("Files")
    addEventListener("dragover", (e) => {
        if (!hasFiles(e)) return
        e.preventDefault()
        e.dataTransfer.dropEffect = "copy"
    })
    addEventListener("drop", (e) => {
        if (!hasFiles(e)) return
        e.preventDefault() // or the browser opens the file instead
        importAll([...e.dataTransfer.files])
    })

    // Chromium holds the files the app was opened with until a consumer is set.
    window.launchQueue?.setConsumer(async (params) => {
        for (const handle of params.files ?? []) {
            try {
                importAll([await handle.getFile()])
            } catch (e) {
                console.warn(`cannot read ${handle.name}`, e)
            }
        }
    })
}
