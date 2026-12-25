#!/usr/bin/env python3
"""Draws icon.png (512x512): the game's gold coin over its meadow (stdlib only)."""
import math
import struct
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
SIZE, SAMPLES = 512, 3


def star(radius, inner):
    points = []
    for i in range(10):
        r, a = radius if i % 2 == 0 else inner, i * math.pi / 5
        points.append((r * math.sin(a), -r * math.cos(a)))
    return points


def inside(points, x, y):
    hit = False
    for (ax, ay), (bx, by) in zip(points, points[-1:] + points[:-1]):
        if (ay > y) != (by > y) and x < (bx - ax) * (y - ay) / (by - ay) + ax:
            hit = not hit
    return hit


def mix(a, b, t):
    t = min(max(t, 0.0), 1.0)
    return tuple(p + (q - p) * t for p, q in zip(a, b))


STAR = star(92, 42)


def colour(x, y):
    """At (x, y) from the middle."""
    # meadow under a soft light, with the path across it
    c = mix((126, 190, 62), (38, 104, 52), math.hypot(x + 40, y + 60) / 380)
    path = abs(y - 150 + 0.18 * x)
    if path < 46:
        c = mix((214, 182, 122), (186, 152, 98), path / 46)
    # the coin's shadow, its edge, rim and face
    if math.hypot((x - 8) / 1.25, (y - 172) / 0.34) < 140:
        c = mix(c, (20, 50, 30), 0.45)
    edge = math.hypot((x - 16) / 0.94, y + 8)
    front = math.hypot(x / 0.94, y + 12)
    sweep = (x - y) / 420
    if edge < 172:
        c = (176, 104, 8)
    if front < 172:
        c = mix((255, 244, 160), (236, 160, 14), 0.5 + sweep)
    if front < 140:
        c = (190, 118, 6)
    if front < 130:
        c = mix((255, 214, 62), (240, 165, 14), 0.5 + sweep)
    sx, sy = x / 0.94, y + 8
    if inside(STAR, sx - 6, sy - 8):
        c = (176, 104, 8)
    if inside(STAR, sx, sy):
        c = mix((255, 252, 214), (255, 214, 70), 0.45 + (sx - sy) / 200)
    # glitter
    for gx, gy, r in ((-160, -150, 46), (176, -96, 30), (150, 118, 22)):
        dx, dy = abs(x - gx) / r, abs(y - gy) / r
        if dx < 1 and dy < 1 and math.sqrt(dx) + math.sqrt(dy) < 1:
            c = (255, 252, 232)
    return c


def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))


pixels = bytearray()
for y in range(SIZE):
    pixels.append(0)
    for x in range(SIZE):
        total = [0.0, 0.0, 0.0]
        for i in range(SAMPLES * SAMPLES):
            px = x + (i % SAMPLES + 0.5) / SAMPLES - SIZE / 2
            py = y + (i // SAMPLES + 0.5) / SAMPLES - SIZE / 2
            total = [t + v for t, v in zip(total, colour(px, py))]
        pixels += bytes([round(t / SAMPLES ** 2) for t in total] + [255])
header = struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0)
(HERE / "icon.png").write_bytes(
    b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(bytes(pixels), 9)) + chunk(b"IEND", b""))
