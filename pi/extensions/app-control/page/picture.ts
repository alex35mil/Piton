/** Comparing two pictures of a page: PNGs as Chromium writes them, 8 bits a channel, with or without transparency. */

import * as zlib from "node:zlib"

/** How much one color of a point may differ and still be the same: text is smoothed a little differently each time. */
const SAME_COLOR = 8

interface Pixels {
    width: number
    height: number
    channels: number
    data: Uint8Array
}

function pixels(png: Buffer): Pixels {
    const [width, height] = [png.readUInt32BE(16), png.readUInt32BE(20)]
    const [depth, color, interlaced] = [png[24], png[25], png[28]]
    const channels = color === 2 ? 3 : color === 6 ? 4 : 0
    if (depth !== 8 || channels === 0 || interlaced !== 0) throw new Error("not a picture of a page")
    const parts: Buffer[] = []
    for (let at = 8; at < png.length; ) {
        const length = png.readUInt32BE(at)
        if (png.toString("latin1", at + 4, at + 8) === "IDAT") parts.push(png.subarray(at + 8, at + 8 + length))
        at += length + 12
    }
    const raw = zlib.inflateSync(Buffer.concat(parts))
    const row = width * channels
    const data = new Uint8Array(row * height)
    for (let y = 0; y < height; y++) {
        const filter = raw[y * (row + 1)]
        const from = y * (row + 1) + 1
        const to = y * row
        for (let x = 0; x < row; x++) {
            const left = x >= channels ? data[to + x - channels]! : 0
            const up = y > 0 ? data[to + x - row]! : 0
            const corner = x >= channels && y > 0 ? data[to + x - row - channels]! : 0
            let guess = 0
            switch (filter) {
                case 1:
                    guess = left
                    break
                case 2:
                    guess = up
                    break
                case 3:
                    guess = (left + up) >> 1
                    break
                case 4: {
                    const [a, b, c] = [Math.abs(up - corner), Math.abs(left - corner), Math.abs(left + up - 2 * corner)]
                    guess = a <= b && a <= c ? left : b <= c ? up : corner
                }
            }
            data[to + x] = raw[from + x]! + guess
        }
    }
    return { width, height, channels, data }
}

/** How many of the points differ, in thousandths; all of them when the sizes do. */
export function difference(before: Buffer, after: Buffer): number {
    if (before.equals(after)) return 0
    const [a, b] = [pixels(before), pixels(after)]
    if (a.width !== b.width || a.height !== b.height || a.channels !== b.channels) return 1000
    let differ = 0
    for (let at = 0; at < a.data.length; at += a.channels) {
        for (let channel = 0; channel < a.channels; channel++) {
            if (Math.abs(a.data[at + channel]! - b.data[at + channel]!) > SAME_COLOR) {
                differ++
                break
            }
        }
    }
    return (differ * 1000) / (a.width * a.height)
}
