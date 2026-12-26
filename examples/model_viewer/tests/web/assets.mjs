// A model with a large texture, made from assets/gem.glb by putting another PNG in it: smooth
// colour fields with some noise, Paeth filtered and deflated as an image tool would.
import { deflateSync, crc32 } from "node:zlib"

function chunk(type, data) {
    const out = Buffer.alloc(12 + data.length)
    out.writeUInt32BE(data.length, 0)
    out.write(type, 4, "latin1")
    data.copy(out, 8)
    out.writeUInt32BE(crc32(out.subarray(4, 8 + data.length)), 8 + data.length)
    return out
}

function paeth(a, b, c) {
    const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c)
    return pa <= pb && pa <= pc ? a : pb <= pc ? b : c
}

function png(size) {
    const stride = size * 4
    const pixels = Buffer.alloc(stride * size)
    let seed = 1
    for (let y = 0; y < size; y++) {
        for (let x = 0; x < size; x++) {
            seed = (Math.imul(seed, 1103515245) + 12345) >>> 0
            const noise = (seed >>> 16) % 12
            pixels.set([(x * 255 / size) + noise, (y * 255 / size) + noise, ((x ^ y) & 255) / 2 + noise, 255], y * stride + x * 4)
        }
    }
    const raw = Buffer.alloc((stride + 1) * size)
    for (let y = 0; y < size; y++) {
        raw[y * (stride + 1)] = 4
        for (let i = 0; i < stride; i++) {
            const at = y * stride + i
            const a = i >= 4 ? pixels[at - 4] : 0, b = y ? pixels[at - stride] : 0, c = y && i >= 4 ? pixels[at - stride - 4] : 0
            raw[y * (stride + 1) + 1 + i] = pixels[at] - paeth(a, b, c)
        }
    }
    const header = Buffer.alloc(13)
    header.writeUInt32BE(size, 0)
    header.writeUInt32BE(size, 4)
    header.set([8, 6, 0, 0, 0], 8)
    return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", header),
        chunk("IDAT", deflateSync(raw, { level: 6 })), chunk("IEND", Buffer.alloc(0))])
}

const pad = (buffer, byte) => Buffer.concat([buffer, Buffer.alloc((4 - buffer.length % 4) % 4, byte)])

/** `glb` with its one image replaced by a `size` x `size` texture. */
export function withTexture(glb, size) {
    const jsonLength = glb.readUInt32LE(12)
    const json = JSON.parse(glb.subarray(20, 20 + jsonLength).toString())
    const bin = glb.subarray(28 + jsonLength)
    const view = json.bufferViews[json.images[0].bufferView]
    const image = png(size)
    // the old image's bytes stay, unused
    view.byteOffset = bin.length
    view.byteLength = image.length
    const data = pad(Buffer.concat([bin, image]), 0)
    json.buffers[0].byteLength = data.length
    const text = pad(Buffer.from(JSON.stringify(json)), 0x20)
    const head = (length, type) => { const b = Buffer.alloc(8); b.writeUInt32LE(length, 0); b.write(type, 4, "latin1"); return b }
    const body = Buffer.concat([head(text.length, "JSON"), text, head(data.length, "BIN\0"), data])
    const start = Buffer.alloc(12)
    start.write("glTF", 0, "latin1")
    start.writeUInt32LE(2, 4)
    start.writeUInt32LE(12 + body.length, 8)
    return Buffer.concat([start, body])
}
