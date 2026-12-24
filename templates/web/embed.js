// How the page behaves inside an <iframe> (docs/WEB_EMBEDDING.md). The host page stays usable: it
// scrolls past the game until the game is used (clicked or tapped), and nothing takes its focus or
// scroll position. main.js and pwa.js switch off the install prompt, the update toast, the
// isolation reload and the wake lock.

export const embedded = window.self !== window.top

export function setupEmbed(canvas) {
    if (!embedded) return
    // Lets wheel and touch scrolling continue into the host page.
    for (const el of [document.documentElement, document.body]) el.style.overscrollBehavior = "auto"
    // The engine decides for the wheel itself; touch is the browser's, by `touch-action`.
    const engage = () => { canvas.style.touchAction = document.hasFocus() ? "none" : "pan-x pan-y" }
    // Capturing, and the pointer too: Firefox does not always tell a frame's window that it gained
    // the focus, only the element that was clicked.
    for (const type of ["focus", "blur", "pointerup", "click"]) addEventListener(type, engage, true)
    engage()
}

/** "Open in new tab", the way out of a frame: there the game has threads and fullscreen. */
export function newTabLink() {
    const a = document.createElement("a")
    a.id = "newtab"
    a.textContent = "Open in new tab"
    a.href = location.href
    a.target = "_blank"
    a.rel = "noopener"
    a.style.cssText = "color:#a8a8c0;font-size:13px"
    a.addEventListener("click", (e) => e.stopPropagation()) // not a click on "start"
    return a
}
