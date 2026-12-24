#!/usr/bin/env python3
"""Draws icon.png (512x512) from the game's own art: the player on a night sky (stdlib only)."""
import struct
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
SIZE, SCALE = 512, 20


def read_png(path):
    """RGBA8, non-interlaced."""
    data, at, idat = path.read_bytes(), 8, b""
    while at < len(data):
        length, kind = struct.unpack(">I4s", data[at:at + 8])
        body = data[at + 8:at + 8 + length]
        if kind == b"IHDR":
            width, height = struct.unpack(">II", body[:8])
            assert body[8:10] == b"\x08\x06", "expected RGBA8"
        elif kind == b"IDAT":
            idat += body
        at += 12 + length
    raw, stride, rows, prior = zlib.decompress(idat), width * 4, [], bytes(width * 4)
    for y in range(height):
        kind, row = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for i in range(stride):
            left, up, corner = row[i - 4] if i >= 4 else 0, prior[i], prior[i - 4] if i >= 4 else 0
            paeth = left + up - corner
            nearest = min((left, up, corner), key=lambda v: abs(paeth - v))
            row[i] = (row[i] + (0, left, up, (left + up) // 2, nearest)[kind]) & 255
        rows.append(row)
        prior = row
    return width, height, rows


def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))


width, height, art = read_png(HERE.parent / "coin_dash" / "assets" / "player.png")
left, top = (SIZE - width * SCALE) // 2, (SIZE - height * SCALE) // 2
pixels = bytearray()
for y in range(SIZE):
    pixels.append(0)
    for x in range(SIZE):
        # A blue glow behind the player, fading to the background color.
        glow = max(0.0, 1.0 - ((x - 256) ** 2 + (y - 256) ** 2) ** 0.5 / 300) ** 1.5
        color = [round(a + (b - a) * glow) for a, b in zip((5, 8, 13), (30, 92, 130))]
        ax, ay = (x - left) // SCALE, (y - top) // SCALE
        if 0 <= ax < width and 0 <= ay < height:
            r, g, b, a = art[ay][ax * 4:ax * 4 + 4]
            color = [(s * a + d * (255 - a)) // 255 for s, d in zip((r, g, b), color)]
        pixels += bytes(color + [255])
header = struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0)
(HERE / "icon.png").write_bytes(
    b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(bytes(pixels), 9)) + chunk(b"IEND", b""))
