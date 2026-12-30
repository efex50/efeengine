#!/usr/bin/env python3
"""Draws icon.png (512x512): stylized physics crate, bouncing ball, and wireframe outline (stdlib only)."""
import math
import struct
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
SIZE, SAMPLES = 512, 2


def mix(a, b, t):
    t = max(0.0, min(1.0, t))
    return tuple(p + (q - p) * t for p, q in zip(a, b))


def dist_seg(px, py, ax, ay, bx, by):
    vx, vy = bx - ax, by - ay
    wx, wy = px - ax, py - ay
    den = vx * vx + vy * vy
    t = 0.0 if den == 0.0 else max(0.0, min(1.0, (wx * vx + wy * vy) / den))
    return math.hypot(px - (ax + vx * t), py - (ay + vy * t))


def inside_poly(pts, x, y):
    hit = False
    for (ax, ay), (bx, by) in zip(pts, pts[-1:] + pts[:-1]):
        if (ay > y) != (by > y) and x < (bx - ax) * (y - ay) / (by - ay) + ax:
            hit = not hit
    return hit


TOP = [(0, -145), (125, -75), (0, -5), (-125, -75)]
LEFT = [(-125, -75), (0, -5), (0, 140), (-125, 70)]
RIGHT = [(0, -5), (125, -75), (125, 70), (0, 140)]
EDGES = [
    ((0, -145), (125, -75)), ((125, -75), (0, -5)), ((0, -5), (-125, -75)), ((-125, -75), (0, -145)),
    ((-125, -75), (-125, 70)), ((0, -5), (0, 140)), ((125, -75), (125, 70)),
    ((-125, 70), (0, 140)), ((0, 140), (125, 70)),
]


def colour(x, y):
    # bright sky gradient backdrop
    t = (y + SIZE * 0.5) / SIZE
    c = mix((42, 108, 206), (170, 212, 238), t)
    if y > 96:
        gx = abs(((x + 400) % 64) - 32)
        c = mix((186, 198, 210), (144, 158, 174), 0.35 if gx < 2 else 0.0)
    # ground shadow under crate
    if math.hypot(x / 1.45, (y - 135) / 0.32) < 118:
        c = mix(c, (24, 48, 72), 0.32)
    # isometric crate faces
    if inside_poly(TOP, x, y):
        c = (248, 184, 62)
    elif inside_poly(LEFT, x, y):
        c = (224, 108, 42)
    elif inside_poly(RIGHT, x, y):
        c = (182, 74, 28)
    # wireframe overlay lines (cyan)
    for (ax, ay), (bx, by) in EDGES:
        if dist_seg(x, y, ax, ay, bx, by) < 5.5:
            c = (48, 246, 224)
            break
    # coral bouncing ball in front-right
    bx, by, br = 96, -128, 56
    d = math.hypot(x - bx, y - by)
    if d < br:
        lx, ly = (x - bx) / br, (y - by) / br
        shade = max(0.0, 0.45 - 0.55 * ly - 0.35 * lx)
        c = mix((46, 196, 182), (242, 255, 252), shade * 0.85)
        if d > br - 5.0:
            c = (250, 255, 112)
    return c


def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))


pixels = bytearray()
for y in range(SIZE):
    pixels.append(0)
    for x in range(SIZE):
        total = [0.0, 0.0, 0.0]
        for i in range(SAMPLES * SAMPLES):
            px = x + (i % SAMPLES + 0.5) / SAMPLES - SIZE * 0.5
            py = y + (i // SAMPLES + 0.5) / SAMPLES - SIZE * 0.5
            total = [t + v for t, v in zip(total, colour(px, py))]
        pixels += bytes([round(t / (SAMPLES * SAMPLES)) for t in total] + [255])
header = struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0)
(HERE / "icon.png").write_bytes(
    b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(bytes(pixels), 9)) + chunk(b"IEND", b"")
)
