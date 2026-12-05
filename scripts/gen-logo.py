#!/usr/bin/env python3
"""Renders the Tangram Terminal logo into assets/logo/: tangram-<size>.png and tangram.ico.

Usage: python -I scripts/gen-logo.py [output folder]     (default: assets/logo next to this script's folder)

Only the Python standard library is used. The geometry is the one of assets/logo/tangram-logo.svg (a 160x160 tile
with two polygons); it is rasterised here with supersampling, so the result is reproducible byte for byte.
For the small sizes (16, 20, 24 px) the tile corner radius is smaller and the ">_" is drawn larger
so that it stays readable at 100 %. The generated files are checked in; the normal build does not run this script.
"""
import os
import struct
import sys
import zlib

SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
TILE = (0x12, 0x16, 0x1C)
TEAL = (0x2E, 0xC4, 0xB6)
YELLOW = (0xF4, 0xB9, 0x42)
# the two polygons of the SVG in glyph units (the group is translated by (15.2, 32) and scaled by 24)
TRIANGLE = [(0, 0), (2, 2), (0, 4)]
PARALLELOGRAM = [(3.4, 3), (5.4, 3), (4.4, 4), (2.4, 4)]
GLYPH_ORIGIN = (15.2, 32.0)
GLYPH_SCALE = 24.0
GLYPH_CENTER = (80.0, 80.0)  # centre of the glyph's bounding box in the 160 unit tile


def style(size):
    """(tile radius, glyph scale factor) in 160 unit tile coordinates."""
    if size <= 24:
        return 24.0, 1.12
    return 32.0, 1.0


def polygon_points(poly, factor):
    pts = []
    for gx, gy in poly:
        x = GLYPH_ORIGIN[0] + gx * GLYPH_SCALE
        y = GLYPH_ORIGIN[1] + gy * GLYPH_SCALE
        x = GLYPH_CENTER[0] + (x - GLYPH_CENTER[0]) * factor
        y = GLYPH_CENTER[1] + (y - GLYPH_CENTER[1]) * factor
        pts.append((x, y))
    return pts


def inside_convex(pts, x, y):
    sign = 0
    n = len(pts)
    for i in range(n):
        x1, y1 = pts[i]
        x2, y2 = pts[(i + 1) % n]
        cross = (x2 - x1) * (y - y1) - (y2 - y1) * (x - x1)
        if cross != 0:
            s = 1 if cross > 0 else -1
            if sign == 0:
                sign = s
            elif s != sign:
                return False
    return True


def inside_tile(x, y, r):
    if x < 0 or y < 0 or x > 160 or y > 160:
        return False
    cx = min(max(x, r), 160 - r)
    cy = min(max(y, r), 160 - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r


def render(size):
    radius, factor = style(size)
    tri = polygon_points(TRIANGLE, factor)
    par = polygon_points(PARALLELOGRAM, factor)
    ss = 8 if size >= 64 else 16  # sub-samples per axis
    unit = 160.0 / size / ss
    rows = []
    for py in range(size):
        row = bytearray()
        for px in range(size):
            acc = [0, 0, 0, 0]  # premultiplied sums
            for sy in range(ss):
                y = (py * ss + sy + 0.5) * unit
                for sx in range(ss):
                    x = (px * ss + sx + 0.5) * unit
                    if not inside_tile(x, y, radius):
                        continue
                    if inside_convex(tri, x, y):
                        c = TEAL
                    elif inside_convex(par, x, y):
                        c = YELLOW
                    else:
                        c = TILE
                    acc[0] += c[0]
                    acc[1] += c[1]
                    acc[2] += c[2]
                    acc[3] += 1
            n = ss * ss
            if acc[3] == 0:
                row += bytes((0, 0, 0, 0))
            else:
                row += bytes(
                    (
                        round(acc[0] / acc[3]),
                        round(acc[1] / acc[3]),
                        round(acc[2] / acc[3]),
                        round(255 * acc[3] / n),
                    )
                )
        rows.append(bytes(row))
    return rows


def png(size, rows):
    def chunk(tag, data):
        body = tag + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    raw = b"".join(b"\x00" + r for r in rows)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def ico(images):
    """images: list of (size, png bytes); PNG-compressed entries (Windows Vista and later)."""
    head = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    entries = b""
    data = b""
    for size, blob in images:
        dim = 0 if size >= 256 else size
        entries += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(blob), offset + len(data))
        data += blob
    return head + entries + data


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(here, "..", "assets", "logo")
    os.makedirs(out, exist_ok=True)
    images = []
    for size in SIZES:
        blob = png(size, render(size))
        with open(os.path.join(out, "tangram-%d.png" % size), "wb") as f:
            f.write(blob)
        images.append((size, blob))
    with open(os.path.join(out, "tangram.ico"), "wb") as f:
        f.write(ico(images))


if __name__ == "__main__":
    main()
