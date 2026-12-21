#!/usr/bin/env python3
"""Render a minimalist 2x Retina macOS DMG background (1320x840 for a 660x420 window).

Pure Python stdlib SDF rasterizer (no Pillow required): frosted light glass backdrop
with a subtle Solar amber radial bloom and a crisp directional arrow guiding
Solar.app (left) -> Applications (right).
"""
import math
import struct
import sys
import zlib


def clamp(v: float, lo: float = 0.0, hi: float = 1.0) -> float:
    return lo if v < lo else (hi if v > hi else v)


def smoothstep(edge0: float, edge1: float, x: float) -> float:
    t = clamp((x - edge0) / (edge1 - edge0))
    return t * t * (3.0 - 2.0 * t)


def sd_segment(px: float, py: float, ax: float, ay: float, bx: float, by: float) -> float:
    pax, pay = px - ax, py - ay
    bax, bay = bx - ax, by - ay
    h = clamp((pax * bax + pay * bay) / (bax * bax + bay * bay))
    dx = pax - bax * h
    dy = pay - bay * h
    return math.hypot(dx, dy)


def sd_round_rect(px: float, py: float, cx: float, cy: float, hw: float, hh: float, r: float) -> float:
    qx = abs(px - cx) - hw + r
    qy = abs(py - cy) - hh + r
    return math.hypot(max(qx, 0.0), max(qy, 0.0)) + min(max(qx, qy), 0.0) - r


def write_png(path: str, w: int, h: int, rgb_rows: list[bytes]) -> None:
    def chunk(tag: bytes, data: bytes) -> bytes:
        return (
            struct.pack(">I", len(data))
            + tag
            + data
            + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)
        )

    raw = b"".join(b"\x00" + row for row in rgb_rows)
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    # pHYs chunk: 144 DPI (5669 px/m) so macOS Finder treats the 1320x840 PNG as 660x420 @2x
    phys = struct.pack(">IIB", 5669, 5669, 1)
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n")
        f.write(chunk(b"IHDR", ihdr))
        f.write(chunk(b"pHYs", phys))
        f.write(chunk(b"IDAT", zlib.compress(raw, 6)))
        f.write(chunk(b"IEND", b""))


def render(out_path: str, w: int = 1320, h: int = 840) -> None:
    # Icon centers in 2x coordinates (matching Finder 1x coords: (175, 200) and (485, 200))
    cy = 400.0
    left_x, right_x = 350.0, 970.0
    mid_x = 660.0

    # Arrow geometry in the middle between the two icons
    ax0, ax1 = mid_x - 62.0, mid_x + 56.0
    head_len, head_half = 28.0, 26.0
    stroke_r = 4.2

    rows: list[bytes] = []
    for y in range(h):
        row = bytearray(w * 3)
        ty = y / (h - 1)
        # Subtle frosted alabaster vertical gradient
        base_r = 247.0 - 7.0 * ty
        base_g = 247.0 - 7.0 * ty
        base_b = 250.0 - 6.0 * ty

        for x in range(w):
            r, g, b = base_r, base_g, base_b

            # Soft Solar amber ambient glow near top-center
            dist_glow = math.hypot((x - mid_x) * 0.72, (y - 120.0) * 1.15)
            glow = math.exp(-(dist_glow * dist_glow) / (440.0 * 440.0)) * 0.085
            r = r * (1.0 - glow) + 245.0 * glow
            g = g * (1.0 - glow) + 169.0 * glow
            b = b * (1.0 - glow) + 57.0 * glow

            # Two subtle frosted drop-well glass pads behind the icons
            for pad_x in (left_x, right_x):
                d_pad = sd_round_rect(x, y, pad_x, cy, 114.0, 114.0, 34.0)
                if d_pad < 2.0:
                    fill_a = smoothstep(1.5, -1.5, d_pad) * 0.55
                    r = r * (1.0 - fill_a) + 255.0 * fill_a
                    g = g * (1.0 - fill_a) + 255.0 * fill_a
                    b = b * (1.0 - fill_a) + 255.0 * fill_a
                if abs(d_pad) < 2.2:
                    ring_a = smoothstep(2.0, 0.0, abs(d_pad)) * 0.09
                    r = r * (1.0 - ring_a) + 20.0 * ring_a
                    g = g * (1.0 - ring_a) + 20.0 * ring_a
                    b = b * (1.0 - ring_a) + 28.0 * ring_a

            # Crisp amber directional arrow (shaft + two chevron arms)
            d_shaft = sd_segment(x, y, ax0, cy, ax1, cy)
            d_up = sd_segment(x, y, ax1 - head_len, cy - head_half, ax1, cy)
            d_dn = sd_segment(x, y, ax1 - head_len, cy + head_half, ax1, cy)
            d_arrow = min(d_shaft, d_up, d_dn) - stroke_r
            if d_arrow < 1.5:
                a = smoothstep(1.4, -1.0, d_arrow)
                # Accessible Solar amber (#C6740C)
                r = r * (1.0 - a) + 198.0 * a
                g = g * (1.0 - a) + 116.0 * a
                b = b * (1.0 - a) + 12.0 * a

            o = x * 3
            row[o] = int(clamp(r, 0.0, 255.0))
            row[o + 1] = int(clamp(g, 0.0, 255.0))
            row[o + 2] = int(clamp(b, 0.0, 255.0))
        rows.append(bytes(row))

    write_png(out_path, w, h, rows)


if __name__ == "__main__":
    out = sys.argv[1] if len(sys.argv) > 1 else "/tmp/solar-dmg-bg.png"
    render(out)
    print(f"Rendered DMG background: {out}")
