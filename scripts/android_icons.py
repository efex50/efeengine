#!/usr/bin/env python3
"""Launcher icons for Android APKs: reads, scales and writes PNG files (stdlib only)."""
import re
import shutil
import struct
import zlib

from android_tools import DEFAULT_ICON_BG, ROOT, AndroidError, warn

LEGACY_ICONS = (("mipmap-mdpi", 48), ("mipmap-hdpi", 72), ("mipmap-xhdpi", 96), ("mipmap-xxhdpi", 144), ("mipmap-xxxhdpi", 192))
ADAPTIVE_ICONS = (("mipmap-mdpi", 108), ("mipmap-hdpi", 162), ("mipmap-xhdpi", 216), ("mipmap-xxhdpi", 324), ("mipmap-xxxhdpi", 432))
ADAPTIVE_SAFE_SCALE = 66.0 / 108.0


def normalize_hex_color(color):
    c = (color or DEFAULT_ICON_BG).strip()
    if not re.fullmatch(r"#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6})", c):
        raise AndroidError(f"invalid hex color '{c}' in .efproj")
    return ("#" + "".join(ch * 2 for ch in c[1:])) if len(c) == 4 else c


def _paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    return a if pa <= pb and pa <= pc else (b if pb <= pc else c)


def _read_png_rgba(path):
    """Decode an 8-bit non-interlaced PNG (color type 0, 2, 4 or 6) to (w, h, rgba)."""
    raw = path.read_bytes()
    if raw[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("not a PNG")
    pos, hdr, idat = 8, None, bytearray()
    while pos + 8 <= len(raw):
        ln = struct.unpack(">I", raw[pos:pos + 4])[0]
        ct, chunk = raw[pos + 4:pos + 8], raw[pos + 8:pos + 8 + ln]
        pos += 12 + ln
        if ct == b"IHDR":
            hdr = struct.unpack(">IIBBBBB", chunk)
        elif ct == b"IDAT":
            idat.extend(chunk)
        elif ct == b"IEND":
            break
    if not hdr:
        raise ValueError("missing IHDR")
    w, h, depth, ctype, comp, flt, ilace = hdr
    if (depth, ilace, comp, flt) != (8, 0, 0, 0) or ctype not in (0, 2, 4, 6):
        raise ValueError(f"unsupported PNG format (depth={depth}, color={ctype}, interlace={ilace})")
    bpp = {0: 1, 2: 3, 4: 2, 6: 4}[ctype]
    stride, data = w * bpp, zlib.decompress(bytes(idat))
    if len(data) != h * (1 + stride):
        raise ValueError("unexpected PNG scanline length")
    prev, rgba = bytearray(stride), bytearray()
    for y in range(h):
        ft, row = data[y * (1 + stride)], bytearray(data[y * (1 + stride) + 1:(y + 1) * (1 + stride)])
        if ft == 1:
            for i in range(bpp, stride):
                row[i] = (row[i] + row[i - bpp]) & 0xFF
        elif ft == 2:
            for i in range(stride):
                row[i] = (row[i] + prev[i]) & 0xFF
        elif ft == 3:
            for i in range(stride):
                row[i] = (row[i] + (((row[i - bpp] if i >= bpp else 0) + prev[i]) >> 1)) & 0xFF
        elif ft == 4:
            for i in range(stride):
                left, ul = (row[i - bpp], prev[i - bpp]) if i >= bpp else (0, 0)
                row[i] = (row[i] + _paeth(left, prev[i], ul)) & 0xFF
        elif ft != 0:
            raise ValueError(f"unknown PNG filter {ft}")
        prev = row
        if ctype == 6:
            rgba.extend(row)
        elif ctype == 2:
            for i in range(0, stride, 3):
                rgba.extend((row[i], row[i + 1], row[i + 2], 255))
        elif ctype == 4:
            for i in range(0, stride, 2):
                rgba.extend((row[i], row[i], row[i], row[i + 1]))
        else:
            for g in row:
                rgba.extend((g, g, g, 255))
    return w, h, bytes(rgba)


def _write_png_rgba(path, w, h, rgba):
    chunk = lambda ct, body: struct.pack(">I", len(body)) + ct + body + struct.pack(">I", zlib.crc32(ct + body) & 0xFFFFFFFF)
    raw = b"".join(b"\x00" + rgba[y * w * 4:(y + 1) * w * 4] for y in range(h))
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b""))


def _compose_square(sw, sh, src, size, scale):
    fit = (size * scale) / max(sw, sh)
    dw, dh = max(1, min(size, round(sw * fit))), max(1, min(size, round(sh * fit)))
    spans = lambda frm, to: [
        [(p, (min((i + 1) * (frm / to), p + 1.0) - max(i * (frm / to), float(p))) / (frm / to))
         for p in range(int(i * (frm / to)), min(int((i + 1) * (frm / to)) + 1, frm))]
        for i in range(to)
    ]
    xs, ys = spans(sw, dw), spans(sh, dh)
    canvas, left, top = bytearray(size * size * 4), (size - dw) // 2, (size - dh) // 2
    for dy, row in enumerate(ys):
        base = ((dy + top) * size + left) * 4
        for dx, col in enumerate(xs):
            sr = sg = sb = sa = 0.0
            for sy, wy in row:
                for sx, wx in col:
                    o = (sy * sw + sx) * 4
                    w = src[o + 3] * wx * wy
                    sr += src[o] * w
                    sg += src[o + 1] * w
                    sb += src[o + 2] * w
                    sa += w
            if sa > 0.0:
                o = base + dx * 4
                canvas[o:o + 4] = bytes(max(0, min(255, round(v))) for v in (sr / sa, sg / sa, sb / sa, sa))
    return bytes(canvas)


def generate_icons(icon_path, res_dir, bg_color):
    """Write legacy + adaptive mipmap icons into res_dir."""
    try:
        w, h, rgba = _read_png_rgba(icon_path)
    except (OSError, ValueError, zlib.error, struct.error) as e:
        warn(f"could not resize {icon_path} ({e}); using it directly as mipmap-xxxhdpi/ic_launcher.png")
        dest = res_dir / "mipmap-xxxhdpi/ic_launcher.png"
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(icon_path, dest)
        return
    for folder, size in LEGACY_ICONS:
        _write_png_rgba(res_dir / folder / "ic_launcher.png", size, size, _compose_square(w, h, rgba, size, 1.0))
    for folder, size in ADAPTIVE_ICONS:
        _write_png_rgba(res_dir / folder / "ic_launcher_foreground.png", size, size, _compose_square(w, h, rgba, size, ADAPTIVE_SAFE_SCALE))
    dst_xml = res_dir / "mipmap-anydpi-v26/ic_launcher.xml"
    dst_xml.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(ROOT / "templates/android/res/mipmap-anydpi-v26/ic_launcher.xml", dst_xml)
    colors = res_dir / "values/colors.xml"
    colors.parent.mkdir(parents=True, exist_ok=True)
    colors.write_text(f'<?xml version="1.0" encoding="utf-8"?>\n<resources>\n    <color name="ic_launcher_background">{normalize_hex_color(bg_color)}</color>\n</resources>\n', encoding="utf-8")
