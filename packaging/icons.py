#!/usr/bin/env python3
"""Draw the Sutra Motion app icon and write every file made from it. Original work; see assets/app-icon/README.md.

The mark is an S laid out like a thread on a square grid of 7 by 7 modules, cut once near its end; the piece after the
cut is oxide red. The geometry below is the only source: the SVGs and the PNGs both come from it. Each PNG is drawn at
its own size on whole pixels, so the strokes stay sharp at 16 px. Needs only Python 3, and `iconutil` (macOS) for the
.icns. The outputs are committed, so builds and packaging never run this.

    python3 packaging/icons.py
"""

import pathlib
import shutil
import struct
import subprocess
import sys
import tempfile
import zlib

ROOT = pathlib.Path(__file__).resolve().parent.parent
DIR = ROOT / "assets/app-icon"
# The file name other platforms' packaging installs the icon under.
ICON_NAME = "ai.storyteller.filmcraft"

BLACK, CREAM, RED = "#11100e", "#f1e7d3", "#b5452c"


def mark(u, gap):
    """The mark's rectangles (x, y, width, height, colour) for modules of `u`, the cut `gap` wide."""
    return [
        (0, 0, 6 * u - gap, u, CREAM),  # top bar, up to the cut
        (0, 0, u, 4 * u, CREAM),
        (0, 3 * u, 7 * u, u, CREAM),  # middle bar
        (6 * u, 3 * u, u, 4 * u, CREAM),
        (0, 6 * u, 7 * u, u, CREAM),  # bottom bar
        (0, 5 * u, u, 2 * u, CREAM),  # the thread's other end
        (6 * u, 0, u, 2 * u, RED),  # the piece after the cut
    ]


def small_mark(u):
    """The mark for 16 px on the macOS grid, where 7 modules do not fit: 5 by 5, no cut, no turned-up end."""
    return [
        (0, 0, 4 * u, u, CREAM),
        (0, 0, u, 3 * u, CREAM),
        (0, 2 * u, 5 * u, u, CREAM),
        (4 * u, 2 * u, u, 3 * u, CREAM),
        (0, 4 * u, 5 * u, u, CREAM),
        (4 * u, 0, u, u, RED),
    ]


def layout(size, macos):
    """The tile (offset, side, corner radius) and the placed mark, in whole pixels, for a `size` px icon."""
    if macos:
        # Apple's grid: the tile is 824 of 1024 px. The small sizes get a larger tile, as Apple's own icons do.
        side = {16: 14, 32: 28}.get(size, 2 * round(size * 824 / 2048))
        radius = side * 184 / 824
    else:
        side, radius = size, 0
    off = (size - side) // 2
    if macos and size == 16:
        rects, span = small_mark(2), 10
    else:
        u = max(2, round(side * 0.094))
        rects, span = mark(u, max(1, round(u * 0.3))), 7 * u
    at = off + (side - span) // 2
    return (off, side, radius), [(x + at, y + at, w, h, c) for x, y, w, h, c in rects]


def svg(size, macos):
    (off, side, radius), rects = layout(size, macos)
    corner = f' rx="{radius:g}"' if radius else ""
    tile = f'<rect x="{off}" y="{off}" width="{side}" height="{side}"{corner} fill="{BLACK}"/>'
    return svg_file(f"0 0 {size} {size}", size, [tile] + [rect(*r) for r in rects])


def mark_svg(ink):
    """The mark alone, for the interface, its cream in `ink`."""
    return svg_file("0 0 336 336", 336, [rect(x, y, w, h, ink if c == CREAM else c) for x, y, w, h, c in mark(48, 14)])


def rect(x, y, w, h, colour):
    return f'<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="{colour}"/>'


def svg_file(view, size, shapes):
    body = "\n".join("  " + s for s in ["<title>Sutra Motion</title>", *shapes])
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{view}" width="{size}" height="{size}">\n{body}\n</svg>\n'


def rgb(colour):
    return bytes.fromhex(colour[1:])


def pixels(size, macos):
    """RGBA rows. Only the tile's round corners need antialiasing: 8 by 8 samples a pixel."""
    (off, side, radius), rects = layout(size, macos)
    rows = [bytearray(4 * size) for _ in range(size)]
    black = rgb(BLACK)
    for y in range(off, off + side):
        rows[y][4 * off : 4 * (off + side)] = (black + b"\xff") * side
    r = int(radius) + (radius > int(radius))
    for y in range(r):
        for x in range(r):
            inside = sum(
                (radius - x - (i + 0.5) / 8) ** 2 + (radius - y - (j + 0.5) / 8) ** 2 <= radius**2
                or x + (i + 0.5) / 8 > radius
                or y + (j + 0.5) / 8 > radius
                for i in range(8)
                for j in range(8)
            )
            alpha = round(inside * 255 / 64)
            for px in (off + x, off + side - 1 - x):
                for py in (off + y, off + side - 1 - y):
                    rows[py][4 * px : 4 * px + 4] = (black if alpha else bytes(3)) + bytes([alpha])
    for x, y, w, h, colour in rects:
        for py in range(y, y + h):
            rows[py][4 * x : 4 * (x + w)] = (rgb(colour) + b"\xff") * w
    return rows


def png(size, macos=False):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    raw = b"".join(b"\0" + bytes(row) for row in pixels(size, macos))
    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")


def ico(sizes):
    """A Windows .ico of PNG entries, as `cargo xtask ico` packs them."""
    images = [png(s) for s in sizes]
    out = struct.pack("<HHH", 0, 1, len(images))
    offset = 6 + 16 * len(images)
    for size, data in zip(sizes, images):
        out += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    return out + b"".join(images)


def icns(out):
    with tempfile.TemporaryDirectory(suffix=".iconset") as tmp:
        for s in (16, 32, 128, 256, 512):
            pathlib.Path(tmp, f"icon_{s}x{s}.png").write_bytes(png(s, macos=True))
            pathlib.Path(tmp, f"icon_{s}x{s}@2x.png").write_bytes(png(2 * s, macos=True))
        subprocess.run(["iconutil", "-c", "icns", "-o", str(out), tmp], check=True)


def main():
    (DIR / "sutra-motion.svg").write_text(svg(512, macos=False))
    (DIR / "sutra-motion-macos.svg").write_text(svg(1024, macos=True))
    (DIR / "sutra-motion-mark.svg").write_text(mark_svg(BLACK))
    (DIR / "sutra-motion-mark-dark.svg").write_text(mark_svg(CREAM))
    # The Dock icon of a build that runs outside its bundle (apps/filmcraft/src/main.rs embeds it).
    (DIR / "sutra-motion-macos-512.png").write_bytes(png(512, macos=True))
    if shutil.which("iconutil"):
        icns(DIR / "sutra-motion.icns")
    else:
        print("warning: iconutil not found (macOS only); sutra-motion.icns not regenerated", file=sys.stderr)
    # Windows, Linux, the web and the nightly channel: the file names their packaging uses.
    sizes = (16, 20, 24, 32, 40, 48, 64, 128, 256)
    for name in ("filmcraft.ico", "filmcraft-nightly.ico"):
        (DIR / name).write_bytes(ico(sizes))
    for s in (16, 24, 32, 48, 64, 128, 256, 512):
        (DIR / f"hicolor/{s}x{s}/apps/{ICON_NAME}.png").write_bytes(png(s))
    (DIR / f"hicolor/scalable/apps/{ICON_NAME}.svg").write_text(svg(512, macos=False))
    (DIR / "filmcraft-nightly.png").write_bytes(png(256))
    (DIR / "filmcraft-nightly-macos-512.png").write_bytes(png(512, macos=True))
    shutil.copyfile(DIR / "sutra-motion.icns", DIR / "filmcraft-nightly.icns")
    (ROOT / "apps/filmcraft-web/web/favicon.png").write_bytes(png(128))
    print(f"icons written to {DIR}")


if __name__ == "__main__":
    main()
