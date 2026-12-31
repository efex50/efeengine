// What is checked on every backend and package. Each scenario opens the pages it needs.

const FROZEN = "freeze=1.5&ui=fallback"
const BARE = "freeze=1.5&ui=none"

/** As examples/model_viewer/tests/pixels.rs: name, spot at 640x480, colour, tolerance. */
const SAMPLES = [
    ["sky", 600, 60, [89, 111, 147], 8],
    ["lit ground", 265, 337, [183, 170, 155], 8],
    ["red sphere", 275, 270, [246, 78, 68], 8],
    ["blue sphere", 411, 225, [45, 75, 155], 8],
    ["chrome sphere under the sky", 400, 267, [76, 92, 124], 8],
    ["normal-mapped panel", 262, 172, [52, 121, 109], 8],
    ["the figure's shirt", 456, 236, [19, 73, 7], 8],
    ["translucent sprite over the ground", 385, 328, [203, 74, 136], 4],
    ["debug line over the sprite", 385, 341, [26, 255, 26], 4],
    ["UI panel", 215, 100, [37, 42, 52], 4],
]
/** The ones that show the 3D scene alone, at the same place at any device pixel ratio. */
const SCENE_SAMPLES = SAMPLES.slice(0, 7)
/** What is behind everything when the sky is off. */
const CLEAR = [33, 39, 53]

/** Run `body(pixels, width, height, ...)` in the page over the decoded PNGs. */
async function decode(page, pngs, body, arg) {
    return page.evaluate(async ({ pngs, source, arg }) => {
        const images = []
        for (const png of pngs) {
            const image = await createImageBitmap(await (await fetch("data:image/png;base64," + png)).blob())
            const context = new OffscreenCanvas(image.width, image.height).getContext("2d", { willReadFrequently: true })
            context.drawImage(image, 0, 0)
            images.push(context.getImageData(0, 0, image.width, image.height))
        }
        return new Function("return " + source)()(images, arg)
    }, { pngs: pngs.map((p) => p.toString("base64")), source: body.toString(), arg })
}

const sample = (page, png, samples, scale = 1) => decode(page, [png], ([image], { samples, scale }) =>
    samples.map(([, x, y]) => Array.from(image.data.slice((y * scale * image.width + x * scale) * 4, (y * scale * image.width + x * scale) * 4 + 3))),
    { samples, scale })

async function expectSamples(page, png, samples, scale) {
    const got = await sample(page, png, samples, scale)
    const wrong = samples.flatMap(([name, , , want, tolerance], i) =>
        got[i].some((c, n) => Math.abs(c - want[n]) > tolerance) ? [`${name}: want ${want}, got ${got[i]}`] : [])
    if (wrong.length) throw new Error(wrong.join("; "))
}

/**
 * Section 11's thresholds: mean absolute channel error at most 2, at most 1% of pixels differing
 * by more than 12. A pixel that matches one of the reference's 3x3 neighbours is silhouette band.
 */
const difference = (page, actual, expected) => decode(page, [actual, expected], ([a, b]) => {
    if (a.width !== b.width || a.height !== b.height) return { size: `${a.width}x${a.height} against ${b.width}x${b.height}` }
    let sum = 0, off = 0, raw = 0
    const far = (i, j) => Math.max(Math.abs(a.data[i] - b.data[j]), Math.abs(a.data[i + 1] - b.data[j + 1]), Math.abs(a.data[i + 2] - b.data[j + 2])) > 12
    for (let y = 0; y < a.height; y++) {
        for (let x = 0; x < a.width; x++) {
            const i = (y * a.width + x) * 4
            for (let c = 0; c < 3; c++) sum += Math.abs(a.data[i + c] - b.data[i + c])
            if (!far(i, i)) continue
            raw++
            let near = false
            for (let dy = -1; dy <= 1 && !near; dy++)
                for (let dx = -1; dx <= 1 && !near; dx++) {
                    const u = x + dx, v = y + dy
                    near = u >= 0 && v >= 0 && u < a.width && v < a.height && !far(i, (v * a.width + u) * 4)
                }
            if (!near) off++
        }
    }
    const pixels = a.width * a.height
    return { mean: sum / pixels / 3, off: off / pixels, raw: raw / pixels }
})

async function expectLikeNative(page, png, native, note, what) {
    const d = await difference(page, png, native)
    if (d.size) throw new Error(`${what}: sizes differ, ${d.size}`)
    note(`${what} against native: mean error ${d.mean.toFixed(2)}, ${(100 * d.off).toFixed(2)}% of pixels off (${(100 * d.raw).toFixed(2)}% with silhouettes)`)
    if (d.mean > 2 || d.off > 0.01) throw new Error(`${what} differs from the native capture`)
}

/** Width, height, centre and size in pixels of the red sphere. */
const redBall = (page, png) => decode(page, [png], ([image]) => {
    let min = [1e9, 1e9], max = [-1, -1], count = 0
    for (let y = 0; y < image.height; y++) {
        for (let x = 0; x < image.width; x++) {
            const [r, g, b] = image.data.subarray((y * image.width + x) * 4)
            if (r > 40 && r > 2 * g && r > 1.8 * b) {
                min = [Math.min(min[0], x), Math.min(min[1], y)]
                max = [Math.max(max[0], x), Math.max(max[1], y)]
                count++
            }
        }
    }
    return { w: max[0] - min[0] + 1, h: max[1] - min[1] + 1, x: (min[0] + max[0]) / 2, y: (min[1] + max[1]) / 2, count }
})

const same = async (page, a, b) => (await difference(page, a, b)).raw < 0.0005

const canvasSize = (page) => page.evaluate(() => [canvas.width, canvas.height])

async function frozen({ open, shot, note, reference }) {
    const { page, backend, host, log } = await open({ query: FROZEN })
    note(`backend ${backend}, package ${host.variant}, crossOriginIsolated ${host.isolated}`)
    const decoding = log.find((l) => l.includes("3D: decoding"))
    note(decoding.replace(/^log: /, ""))
    const png = await shot(page, "scene")
    await expectSamples(page, png, SAMPLES.filter(([name]) => name === "UI panel"))
    // The scene without the panel: its font is the browser's own, and a wide one covers samples.
    const bare = await open({ query: BARE })
    const scene = await shot(bare.page, "scene-bare")
    await expectSamples(bare.page, scene, SAMPLES.filter(([name]) => name !== "UI panel"))
    await expectLikeNative(bare.page, scene, reference(640, 480), note, "640x480")
}

async function resize({ open, shot, note, reference }) {
    const { page } = await open({ query: BARE })
    for (const [width, height] of [[480, 480], [800, 400], [400, 800], [640, 480]]) {
        await page.setViewportSize({ width, height })
        await page.waitForTimeout(1500)
        const size = await canvasSize(page)
        if (size[0] !== width || size[1] !== height) throw new Error(`the canvas is ${size}, wanted ${width},${height}`)
        const png = await shot(page, `resized-${width}x${height}`)
        await expectLikeNative(page, png, reference(width, height), note, `resized to ${width}x${height}`)
        const ball = await redBall(page, png)
        note(`red sphere at ${width}x${height}: ${ball.w} x ${ball.h} px`)
        if (ball.count < 100 || ball.w / ball.h < 0.9 || ball.w / ball.h > 1.12) throw new Error("the sphere is not round")
    }
}

async function pixelRatio({ open, shot, note, target }) {
    const { page } = await open({ query: BARE, scale: 2 })
    const size = await canvasSize(page)
    if (size[0] !== 1280 || size[1] !== 960) throw new Error(`at ratio 2 the canvas is ${size}`)
    const png = await shot(page, "dpr2", { scale: "device" })
    await expectSamples(page, png, SCENE_SAMPLES, 2)
    const ball = await redBall(page, png)
    note(`device pixel ratio 2: canvas ${size.join("x")}, red sphere ${ball.w} x ${ball.h} px, scene samples right`)
    if (ball.w / ball.h < 0.9 || ball.w / ball.h > 1.12) throw new Error("the sphere is not round")
}

/**
 * The pixels a switch changes, from the frame with it on and the one with it off: in the browser
 * and natively. `darker` counts only what the switch darkens (a shadow), else any change.
 * `unmatched` is the share of one side's pixels with none of the other side's within a pixel.
 */
const changes = (page, pngs, darker) => decode(page, pngs, (images, darker) => {
    const { width, height } = images[0]
    let brighter = 0
    const mask = (on, off) => {
        const out = new Uint8Array(width * height)
        for (let p = 0; p < out.length; p++) {
            const d = [0, 1, 2].map((c) => off.data[p * 4 + c] - on.data[p * 4 + c])
            out[p] = darker ? d[0] + d[1] + d[2] > 12 : Math.max(...d.map(Math.abs)) > 8
            if (darker && Math.min(...d) < -2) brighter++
        }
        return out
    }
    const browser = mask(images[0], images[1])
    const inBrowser = brighter
    const native = mask(images[2], images[3])
    const unmatched = (a, b) => {
        let count = 0, lone = 0
        for (let y = 0; y < height; y++) {
            for (let x = 0; x < width; x++) {
                if (!a[y * width + x]) continue
                count++
                let near = false
                for (let v = Math.max(y - 1, 0); v <= Math.min(y + 1, height - 1); v++)
                    for (let u = Math.max(x - 1, 0); u <= Math.min(x + 1, width - 1); u++) near ||= b[v * width + u]
                if (!near) lone++
            }
        }
        return { count, lone: lone / Math.max(count, 1) }
    }
    const [a, b] = [unmatched(browser, native), unmatched(native, browser)]
    return { browser: a.count, native: b.count, unmatched: Math.max(a.lone, b.lone), brighter: inBrowser }
}, darker)

/** The frozen scene without the panel, with a switch on and off, against the native pair. */
async function switched({ open, shot, note, reference }, what, name, darker) {
    const frames = []
    for (const query of ["", `&${name}=off`]) {
        const { page } = await open({ query: `freeze=1.5&ui=none${query}` })
        frames.push({ page, png: await shot(page, `${name}-${query ? "off" : "on"}`) })
        // a page that goes on drawing starves the next one of a software adapter
        await setHidden(page, true)
    }
    const natives = [reference(640, 480), reference(640, 480, { [name]: "off" })]
    await expectLikeNative(frames[1].page, frames[1].png, natives[1], note, `${name} off`)
    const d = await changes(frames[0].page, [frames[0].png, frames[1].png, ...natives], darker)
    note(`${what}: ${d.browser} px (native ${d.native}), ${(100 * d.unmatched).toFixed(2)}% without a native neighbour`)
    if (d.native < 1500 || d.unmatched > 0.02) throw new Error(`${what} is not where the native capture has it`)
    if (d.brighter) throw new Error(`${d.brighter} pixels are brighter with shadows`)
    return d
}

const shadows = (run) => switched(run, "shadow", "shadows", true)

/** Where the sky shows and what takes its colour; then that it turns with an orbiting camera. */
async function sky(run) {
    const { open, shot, note, reference } = run
    await switched(run, "changed by the sky", "sky", false)
    const turned = await open({ query: "freeze=1.5&ui=none&yaw=0.9" })
    await expectLikeNative(turned.page, await shot(turned.page, "sky-turned"), reference(640, 480, { yaw: "0.9" }), note, "camera turned by 0.9 rad")
    await setHidden(turned.page, true)

    const { page } = await open({ query: "freeze=1.5" })
    const before = await shot(page, "sky-before-drag")
    await page.mouse.move(500, 120)
    await page.mouse.down()
    await page.mouse.move(580, 120, { steps: 8 })
    await page.mouse.up()
    await page.waitForTimeout(800)
    const on = await shot(page, "sky-dragged")
    await page.locator("#ui").getByRole("button", { name: "Sky: on" }).click()
    await page.mouse.move(500, 120)
    await page.waitForTimeout(800)
    const off = await shot(page, "sky-dragged-off")
    // right of the panel: where the frame without the sky shows the clear colour, and elsewhere
    const d = await decode(page, [before, on, off], ([before, on, off], clear) => {
        const far = (a, b, i, by) => [0, 1, 2].some((c) => Math.abs(a.data[i + c] - b[c]) > by)
        const at = (image, i) => image.data.subarray(i, i + 3)
        let background = 0, turned = 0, geometry = 0, tinted = 0
        for (let y = 0; y < on.height; y++) {
            for (let x = 270; x < on.width; x++) {
                const i = (y * on.width + x) * 4
                if (!far(off, clear, i, 2)) {
                    background++
                    turned += far(before, at(on, i), i, 6)
                } else {
                    geometry++
                    tinted += far(on, at(off, i), i, 2)
                }
            }
        }
        return { background, turned: turned / background, geometry, tinted }
    }, CLEAR)
    note(`after a drag: ${d.background} px of sky, ${(100 * d.turned).toFixed(0)}% of them changed by the turn; ` +
        `${d.tinted} of ${d.geometry} px of geometry take the sky's colour`)
    // only the two polished spheres may differ: at this size under 4000 px together
    if (d.background < 50_000 || d.turned < 0.3 || d.tinted > 4000 || d.tinted < 500)
        throw new Error("the sky does not turn behind the geometry")
}

/** The panel's buttons give the very frame a page started with the switch has. */
async function switches({ open, shot, note }) {
    const { page } = await open({ query: "freeze=1.5" })
    const button = (name) => page.locator("#ui").getByRole("button", { name })
    // right of the panel, whose buttons show hover and focus
    const settled = async (page) => {
        await page.mouse.move(500, 120)
        await page.waitForTimeout(800)
        return page.screenshot({ clip: { x: 270, y: 0, width: 370, height: 480 } })
    }
    const start = await settled(page)
    for (const [label, name] of [["Shadows", "shadows"], ["Sky", "sky"]]) {
        await button(`${label}: on`).click()
        await button(`${label}: off`).waitFor()
        const clicked = await settled(page)
        const other = await open({ query: `freeze=1.5&${name}=off` })
        const wanted = await settled(other.page)
        await other.page.close()
        if (await same(page, start, clicked)) throw new Error(`the ${label} button changes nothing`)
        if (!await same(page, clicked, wanted)) throw new Error(`${label} off differs from ${name}=off`)
        await page.bringToFront()
        await button(`${label}: off`).click()
        await button(`${label}: on`).waitFor()
        if (!await same(page, start, await settled(page))) throw new Error(`${label} on again differs from the start`)
    }
    await shot(page, "switches")
    note("the Shadows and Sky buttons switch exactly what shadows=off and sky=off do, and back")
}

/**
 * The frozen figure at two times of both clips against the native captures. The figure is too small
 * for the whole-frame thresholds to notice it, so what differs between the two times (the limbs and
 * their shadow) is compared by itself as well.
 */
async function figure({ open, shot, note, reference }) {
    for (const clip of ["walk", "wave"]) {
        const frames = [], natives = []
        for (const anim of ["0.25", "0.75"]) {
            const { page } = await open({ query: `freeze=1.5&ui=none&anim=${anim}&clip=${clip}` })
            const png = await shot(page, `figure-${clip}-${anim}`)
            const native = reference(640, 480, { anim, clip })
            await expectLikeNative(page, png, native, note, `${clip} at ${anim} s`)
            await setHidden(page, true)
            frames.push({ page, png })
            natives.push(native)
        }
        const d = await changes(frames[0].page, [...frames.map((f) => f.png), ...natives], false)
        note(`${clip}: ${d.browser} px differ between the two times (native ${d.native}), ${(100 * d.unmatched).toFixed(2)}% without a native neighbour`)
        if (d.native < 300 || d.unmatched > 0.02) throw new Error(`the figure does not ${clip} as the native captures have it`)
    }
}

/** The pixels of the figure's green, which nothing else has, as indices. */
const greenPixels = (page, png) => decode(page, [png], ([image]) => {
    const found = []
    for (let p = 0; p < image.width * image.height; p++) {
        const [r, g, b] = image.data.subarray(p * 4)
        if (g > 30 && g > 1.5 * r && g > 1.5 * b && p % image.width > 300) found.push(p)
    }
    return found
})

/** The most green pixels by which one of a second's worth of frames differs from the first. */
async function stirs(page) {
    const first = new Set(await greenPixels(page, await page.screenshot()))
    if (first.size < 200) throw new Error(`the figure is not there: ${first.size} green pixels`)
    let most = 0
    for (let i = 0; i < 5; i++) {
        await page.waitForTimeout(230)
        const now = await greenPixels(page, await page.screenshot())
        const kept = now.filter((p) => first.has(p)).length
        most = Math.max(most, now.length + first.size - 2 * kept)
    }
    return most
}

/** The figure plays, Pause holds it, and the clip button gives the frame `clip=wave` starts with. */
async function animation({ open, shot, note }) {
    const { page } = await open({})
    const button = (name) => page.locator("#ui").getByRole("button", { name })
    const playing = await stirs(page)
    await button("Pause").click()
    await button("Resume").waitFor()
    await page.waitForTimeout(500)
    const paused = await stirs(page)
    await button("Resume").click()
    await button("Pause").waitFor()
    const resumed = await stirs(page)
    note(`figure pixels changing within a second: ${playing} playing, ${paused} paused, ${resumed} resumed`)
    // the circling lamp still changes the light on a figure that stands
    if (!(playing > 100 && resumed > 100 && paused < 30)) throw new Error("the figure does not play and pause")
    await setHidden(page, true)

    const frozen = await open({ query: "freeze=1.5&anim=0.25" })
    const settled = async (page) => {
        await page.mouse.move(600, 60)
        await page.waitForTimeout(1500)
        return page.screenshot({ clip: { x: 270, y: 0, width: 370, height: 480 } })
    }
    const walk = await settled(frozen.page)
    await frozen.page.locator("#ui").getByRole("button", { name: "Clip: walk" }).click()
    await frozen.page.locator("#ui").getByRole("button", { name: "Clip: wave" }).waitFor()
    const clicked = await settled(frozen.page)
    const bottom = await frozen.page.locator("#ui").getByRole("button", { name: "Clip: wave" }).boundingBox()
    if (bottom.y + bottom.height > 480) throw new Error(`the panel does not fit 640x480: ${JSON.stringify(bottom)}`)
    await setHidden(frozen.page, true)
    const wave = await open({ query: "freeze=1.5&anim=0.25&clip=wave" })
    const wanted = await settled(wave.page)
    await shot(wave.page, "clip-wave")
    if (await same(wave.page, walk, clicked)) throw new Error("the Clip button changes nothing")
    if (!await same(wave.page, clicked, wanted)) throw new Error("the clicked clip differs from clip=wave")
    note(`the Clip button blends to exactly what clip=wave shows; the panel ends at y = ${(bottom.y + bottom.height).toFixed(0)}`)
}

/** The page's own visibility handling: main.js pauses the game while `document.hidden`. */
const setHidden = (page, hidden) => page.evaluate((hidden) => {
    Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden })
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => hidden ? "hidden" : "visible" })
    document.dispatchEvent(new Event("visibilitychange"))
}, hidden)

async function tab({ open, shot, note }) {
    const { page } = await open({ query: "ui=none" })
    const moving = async () => {
        const a = await page.screenshot()
        await page.waitForTimeout(1200)
        return !await same(page, a, await page.screenshot())
    }
    if (!await moving()) throw new Error("the scene does not move")
    await setHidden(page, true)
    await page.waitForTimeout(500)
    if (await moving()) throw new Error("the scene moves while the tab is hidden")
    await setHidden(page, false)
    await page.waitForTimeout(500)
    if (!await moving()) throw new Error("the scene does not move after the tab came back")
    // The table turns, so the ball can be behind another object for a while.
    let ball = await redBall(page, await shot(page, "shown-again"))
    for (let i = 0; i < 40 && ball.count < 100; i++) {
        await page.waitForTimeout(500)
        ball = await redBall(page, await shot(page, "shown-again"))
    }
    if (ball.count < 100) throw new Error("the scene is gone after the tab came back")
    note("hidden tab pauses the turntable, showing it resumes")
}

async function panel({ open, shot, note }) {
    const { page } = await open({})
    const ui = page.locator("#ui")
    await ui.getByText("Fetched: ready").waitFor()
    const button = (name) => ui.getByRole("button", { name })
    // the whole canvas, as the table may stand at any angle
    const brightness = async () => decode(page, [await page.screenshot()], ([image]) => {
        let sum = 0
        for (let i = 0; i < image.data.length; i += 4) sum += image.data[i] + image.data[i + 1] + image.data[i + 2]
        return sum / image.data.length * 4 / 3
    })
    await button("Pause").click()
    await button("Resume").waitFor()
    await page.waitForTimeout(500)
    const still = await shot(page, "panel-paused")
    await page.waitForTimeout(1200)
    if (!await same(page, still, await page.screenshot())) {
        // the lamp keeps circling while paused; the turntable does not
        const [a, b] = [await redBall(page, still), await redBall(page, await page.screenshot())]
        if (Math.abs(a.x - b.x) > 2 || Math.abs(a.y - b.y) > 2) throw new Error("Pause does not stop the turntable")
    }
    const lit = await brightness()
    await button("Sun: on").click()
    await button("Sun: off").waitFor()
    await page.waitForTimeout(600)
    const sunless = await brightness()
    await button("Lamp: on").click()
    await button("Lamp: off").waitFor()
    await page.waitForTimeout(600)
    const dark = await brightness()
    await shot(page, "panel-dark")
    if (!(sunless < lit - 1 && dark < sunless)) throw new Error(`the scene did not darken: ${lit}, ${sunless}, ${dark}`)
    // The lamp circles (4.8 s a round) and lights little of the picture from some places.
    await button("Lamp: off").click()
    await button("Lamp: on").waitFor()
    let lamp = 0
    for (const end = Date.now() + 15_000; lamp < dark + 1 && Date.now() < end;) lamp = Math.max(lamp, await brightness())
    if (lamp < dark + 1) throw new Error(`the lamp does not light the scene: ${dark} without, at most ${lamp} with it`)
    await button("Sun: off").click()
    await button("Sun: on").waitFor()
    const before = await redBall(page, await page.screenshot())
    await button("Resume").click()
    await button("Pause").waitFor()
    await page.waitForTimeout(1500)
    const after = await redBall(page, await page.screenshot())
    if (Math.abs(before.x - after.x) + Math.abs(before.y - after.y) < 4) throw new Error("Resume does not turn the table")
    note(`HTML panel: pause, sun, lamp, resume work (mean brightness ${lit.toFixed(1)} -> ${sunless.toFixed(1)} -> ${dark.toFixed(1)})`)
}

async function orbit({ open, shot, note, target }) {
    const real = target !== "firefox"
    const { page } = await open({ query: FROZEN, touch: real })
    const look = async (name) => {
        await page.waitForTimeout(800)
        return redBall(page, await shot(page, `orbit-${name}`))
    }
    const moved = (a, b) => Math.hypot(a.x - b.x, a.y - b.y)
    const start = await look("start")
    await page.mouse.move(500, 120)
    await page.mouse.down()
    await page.mouse.move(540, 140, { steps: 8 })
    await page.mouse.up()
    const dragged = await look("mouse")
    if (moved(start, dragged) < 10) throw new Error("a mouse drag does not turn the camera")
    await page.mouse.wheel(0, -200)
    const zoomed = await look("wheel")
    if (zoomed.count < dragged.count * 1.1) throw new Error(`the wheel does not zoom in: ${dragged.count} -> ${zoomed.count}`)
    note(`mouse drag moved the red sphere ${moved(start, dragged).toFixed(0)} px, wheel grew it ${dragged.count} -> ${zoomed.count} px`)
    // Chromium takes real touches through its input pipeline. Playwright has no multi-touch for
    // Firefox: there the pointer events a touch screen would cause are dispatched on the canvas.
    const session = real && await page.context().newCDPSession(page)
    let down = []
    const synthetic = (type, points) => page.evaluate(({ type, points }) => {
        points.forEach(([x, y], id) => canvas.dispatchEvent(new PointerEvent(type, { pointerId: 100 + id, pointerType: "touch",
            clientX: x, clientY: y, isPrimary: id === 0, button: type === "pointermove" ? -1 : 0,
            buttons: type === "pointerup" ? 0 : 1, bubbles: true, cancelable: true })))
    }, { type, points })
    const send = async (type, points) => {
        if (real) return session.send("Input.dispatchTouchEvent", { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) })
        const up = type === "touchEnd"
        await synthetic({ touchStart: "pointerdown", touchMove: "pointermove", touchEnd: "pointerup" }[type], up ? down : points)
        down = up ? [] : points
    }
    const gesture = async (from, to) => {
        await send("touchStart", from)
        for (let i = 1; i <= 8; i++) {
            await send("touchMove", from.map(([x, y], n) => [x + (to[n][0] - x) * i / 8, y + (to[n][1] - y) * i / 8]))
            await page.waitForTimeout(60)
        }
        await send("touchEnd", [])
    }
    await gesture([[500, 120]], [[460, 100]])
    const oneFinger = await look("touch")
    if (moved(zoomed, oneFinger) < 10) throw new Error("one finger does not turn the camera")
    await gesture([[470, 130], [530, 130]], [[380, 130], [620, 130]])
    const apart = await look("pinch-out")
    await gesture([[380, 130], [620, 130]], [[480, 130], [520, 130]])
    const together = await look("pinch-in")
    if (!(apart.count > oneFinger.count * 1.2 && together.count < apart.count * 0.8))
        throw new Error(`pinch does not zoom: ${oneFinger.count} -> ${apart.count} -> ${together.count}`)
    note(`${real ? "touch" : "synthetic touch pointer events"}: one finger moved it ${moved(zoomed, oneFinger).toFixed(0)} px, pinch ${oneFinger.count} -> ${apart.count} -> ${together.count} px`)
}

/** Zooming all the way in leaves parts outside the view; they are not drawn. */
async function culled({ open, shot, note }) {
    const { page, until } = await open({ query: FROZEN })
    await page.mouse.move(500, 120)
    for (let i = 0; i < 20; i++) await page.mouse.wheel(0, -200)
    const line = await until(/Drawn \d+, culled [1-9]/)
    await shot(page, "zoomed-in")
    note(line.replace(/^.*\[model_viewer\] /, ""))
}

/** Frames keep coming while the model is on its way, and it appears when it arrives. */
async function delayed({ open, shot, note, state, variant }) {
    state.glbDelay = 3000
    const { page, until, log } = await open({ ready: false })
    const ui = page.locator("#ui")
    await ui.getByText("Fetched: loading").waitFor()
    await ui.getByText("Drawn 12, culled 0").waitFor()
    const a = await shot(page, "loading")
    await page.waitForTimeout(500)
    if (await same(page, a, await page.screenshot())) throw new Error("no frames while the model loads")
    const line = await until(/Fetched: ready/)
    await ui.getByText("Drawn 13, culled 0").waitFor()
    await shot(page, "arrived")
    const decoding = log.find((l) => l.includes("3D: decoding assets/gem.glb"))
    const wanted = variant === "mt" ? "on a worker" : "in steps"
    if (!decoding?.includes(wanted)) throw new Error(`wanted decoding ${wanted}, got ${decoding}`)
    note(`${line.replace(/^.*\[model_viewer\] /, "")}; decoded ${wanted}`)
}

/** The longest frame (gap between animation frames) while a large texture arrives and decodes. */
async function large({ open, note, state, shot }) {
    for (const size of [1024, 2048]) {
        // Held back until the usual frames are measured, however long a slow machine takes to start.
        let send
        state.glbGate = new Promise((resolve) => send = resolve)
        const { page, until, log } = await open({ query: `fetch=assets/big${size}.glb`, ready: false })
        await until(/Drawn 12, culled 0/)
        await page.evaluate(() => {
            window.__frames = []
            let last = performance.now()
            const tick = () => {
                const now = performance.now()
                window.__frames.push([now, now - last])
                last = now
                requestAnimationFrame(tick)
            }
            requestAnimationFrame(tick)
        })
        await page.waitForFunction(() => window.__frames.length >= 20, null, { timeout: 120_000 })
        await page.waitForTimeout(150)
        send()
        const arrival = await page.evaluate(() => performance.now())
        await until(/Fetched: ready/)
        const ready = await page.evaluate(() => performance.now())
        await until(/Drawn 13, culled 0/)
        await page.waitForTimeout(1500)
        const frames = await page.evaluate(() => window.__frames)
        const gaps = (from, to) => frames.filter(([t]) => t > from && t <= to).map(([, d]) => d)
        const quiet = gaps(0, arrival - 100).sort((a, b) => a - b)
        const loading = gaps(arrival - 100, ready + 1400)
        const decoding = log.find((l) => l.includes(`3D: decoding assets/big${size}.glb`)) ?? ""
        await shot(page, `big${size}`)
        note(`${size} px texture: longest frame ${Math.max(...loading).toFixed(0)} ms while loading (usual ${quiet[quiet.length >> 1].toFixed(0)} ms, ` +
            `worst before ${quiet.at(-1).toFixed(0)} ms), ready ${((ready - arrival) / 1000).toFixed(1)} s after arrival, ${decoding.replace(/^.*\) /, "")}`)
        state.glbGate = null
    }
}

export const SCENARIOS = { frozen, shadows, sky, switches, figure, animation, resize, pixelRatio, tab, panel, orbit, culled, delayed, large }
