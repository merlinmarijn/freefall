"""Draw freefall.ico, the icon of Freefall.exe. Stdlib only.

    python make_icon.py [freefall.ico]

The same drawing as the macOS app's icon (app/scripts/make_icon.swift): the
Freefall drop of assets/freefall-logo-light.png on the midnight tile. Windows
icons fill their box, so the tile has a thinner margin than on macOS and no
shadow below it. Every size is drawn on its own instead of scaled down, and
the small ones (the tray, the title bar) leave out the rim and show a larger
drop. The result is committed: run this again only to change the icon.
"""

from __future__ import annotations

import math
import struct
import sys
import zlib
from pathlib import Path

SIZES = (16, 20, 24, 32, 40, 48, 64, 128, 256)

Color = tuple[float, float, float]


def rgb(value: int) -> Color:
    return ((value >> 16 & 255) / 255, (value >> 8 & 255) / 255, (value & 255) / 255)


def ramp(stops: list[tuple[float, Color]], t: float) -> Color:
    t = min(max(t, 0.0), 1.0)
    for (t0, c0), (t1, c1) in zip(stops, stops[1:]):
        if t <= t1:
            k = (t - t0) / (t1 - t0)
            return tuple(a + (b - a) * k for a, b in zip(c0, c1))
    return stops[-1][1]


def over(top: Color, alpha: float, below: Color) -> Color:
    return tuple(t * alpha + b * (1 - alpha) for t, b in zip(top, below))


TILE = [(0.0, rgb(0x1C233B)), (0.55, rgb(0x12172A)), (1.0, rgb(0x0B0E1A))]
DROP = [(0.0, rgb(0xFF9666)), (0.52, rgb(0xFF6233)), (1.0, rgb(0xDF4216))]
GLOW = rgb(0xFF6233)
WHITE = (1.0, 1.0, 1.0)


def in_drop(x: float, y: float) -> bool:
    """Is a point of the logo's 28 x 28 box in the drop: tip (3, 3), tangents
    to a circle of radius 9 around (16, 16)?"""
    if (x - 16) ** 2 + (y - 16) ** 2 <= 81:
        return True

    def side(ax: float, ay: float, bx: float, by: float) -> bool:
        return (bx - ax) * (y - ay) - (by - ay) * (x - ax) >= 0

    # The triangle between the tip and the two points where the tangents touch.
    return side(3, 3, 18.43, 7.34) and side(18.43, 7.34, 7.34, 18.43) and side(7.34, 18.43, 3, 3)


def sample(u: float, v: float, px: int) -> tuple[Color, float]:
    """Color and coverage at a point of the unit square."""
    small = px <= 32
    margin = 0.0 if small else 0.03
    x, y = (u - margin) / (1 - 2 * margin), (v - margin) / (1 - 2 * margin)
    # Signed distance to the rounded tile, negative inside.
    radius = 0.225
    dx, dy = abs(x - 0.5) - (0.5 - radius), abs(y - 0.5) - (0.5 - radius)
    edge = math.hypot(max(dx, 0), max(dy, 0)) + min(max(dx, dy), 0) - radius
    if edge > 0:
        return (0.0, 0.0, 0.0), 0.0
    c = ramp(TILE, (x + y) / 2)
    away = math.hypot(x - 0.54, y - 0.56) / 0.58
    glow = 0.34 - 0.24 * away / 0.45 if away < 0.45 else max(0.10 * (1 - away) / 0.55, 0.0)
    c = over(GLOW, glow, c)
    if not small and edge > -0.008:
        c = over(WHITE, 0.14, c)
    # The drop spans 3..25 of its 28 x 28 box: center it by what is drawn.
    scale = 28 / (0.96 if small else 0.80)
    dropx, dropy = (x - 0.5) * scale + 14, (y - 0.5) * scale + 14
    if in_drop(dropx, dropy):
        c = ramp(DROP, ((dropx - 3) * 20 + (dropy - 3) * 21) / (20**2 + 21**2))
        # The highlight: an ellipse tilted by 45 degrees.
        hx, hy = dropx - 13.6, dropy - 13.8
        a, b = (hx - hy) / math.sqrt(2), (hx + hy) / math.sqrt(2)
        if (a / 4.2) ** 2 + (b / 2.4) ** 2 <= 1:
            c = over(WHITE, 0.34, c)
    return c, 1.0


def draw(px: int) -> list[bytes]:
    """Rows of RGBA, each pixel the mean of many points."""
    n = 8 if px <= 64 else 4
    rows = []
    for py in range(px):
        row = bytearray()
        for qx in range(px):
            total, cover = [0.0, 0.0, 0.0], 0.0
            for i in range(n * n):
                c, a = sample((qx + (i % n + 0.5) / n) / px, (py + (i // n + 0.5) / n) / px, px)
                cover += a
                for k in range(3):
                    total[k] += c[k] * a
            row += bytes(round(255 * t / cover) if cover else 0 for t in total)
            row.append(round(255 * cover / n**2))
        rows.append(bytes(row))
    return rows


def png(px: int, rows: list[bytes]) -> bytes:
    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    head = struct.pack(">IIBBBBB", px, px, 8, 6, 0, 0, 0)
    pixels = zlib.compress(b"".join(b"\0" + r for r in rows), 9)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", pixels) + chunk(b"IEND", b"")


def bitmap(px: int, rows: list[bytes]) -> bytes:
    """The classic icon image: BGRA from the bottom up, then an empty 1-bit mask."""
    head = struct.pack("<IiiHHIIiiII", 40, px, 2 * px, 1, 32, 0, 0, 0, 0, 0, 0)
    body = b"".join(bytes(r[i + k] for i in range(0, 4 * px, 4) for k in (2, 1, 0, 3)) for r in reversed(rows))
    return head + body + bytes((px + 31) // 32 * 4 * px)


def main(argv: list[str]) -> int:
    out = Path(argv[1]) if len(argv) > 1 else Path(__file__).with_name("freefall.ico")
    # Only the 256 pixel image as PNG: every part of Windows, the installer's
    # own code included, reads the smaller ones as bitmaps.
    images = [(px, png(px, draw(px)) if px >= 256 else bitmap(px, draw(px))) for px in SIZES]
    table, at = struct.pack("<HHH", 0, 1, len(images)), 6 + 16 * len(images)
    for px, data in images:
        table += struct.pack("<BBBBHHII", px % 256, px % 256, 0, 0, 1, 32, len(data), at)
        at += len(data)
    out.write_bytes(table + b"".join(data for _, data in images))
    print(f"wrote {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
